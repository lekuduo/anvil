//! Drives an ACP agent on its own runtime and reports what it does.
//!
//! The protocol SDK needs a Tokio runtime — it spawns tasks, races futures and
//! imposes timeouts. Warp's UI runs on its own executor and its models are not
//! `Send`. Rather than force either side onto the other's runtime, a session
//! owns a Tokio runtime on a background thread and talks to the UI over
//! channels.
//!
//! What crosses the boundary is already translated. The background thread
//! turns protocol updates into [`ClientAction`]s, so the UI thread only has to
//! apply them — it never sees an ACP type or blocks on the agent.

use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    ContentBlock, InitializeRequest, NewSessionRequest, PromptRequest, RequestPermissionRequest,
    ResumeSessionRequest, SessionId, SessionNotification, TextContent,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, ConnectionTo};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use warp_multi_agent_api::ClientAction;

use crate::{TaskId, Translator};

/// Something that happened in an agent session, ready for the UI to apply.
#[derive(Debug)]
pub enum SessionEvent {
    /// Actions to apply to the conversation.
    Actions(Vec<ClientAction>),
    /// The agent is waiting on a permission decision.
    ///
    /// The actions render the dialog; the answer travels back as
    /// [`SessionCommand::AnswerPermission`] naming this `question_id`. Until
    /// it does, the agent is blocked.
    PermissionRequested {
        question_id: String,
        actions: Vec<ClientAction>,
    },
    /// The agent opened its session and named it.
    ///
    /// The id belongs to the agent's own storage, and naming it again in a
    /// later process is what lets a conversation outlive the one it started
    /// in. It arrives before any output, since nothing can be produced until
    /// there is a session to produce it.
    Started { session_id: String },
    /// The prompt finished. The agent is idle but the session is still open.
    TurnEnded,
    /// The session ended and no further events will arrive.
    ///
    /// Carries a message when it ended in failure. A session that ends while
    /// a turn is in flight leaves the conversation unfinished, so the UI needs
    /// to know rather than waiting indefinitely.
    Closed { error: Option<String> },
}

/// Something the UI asks of a running session.
#[derive(Debug)]
pub enum SessionCommand {
    /// Send a prompt to the agent.
    Prompt(String),
    /// Answer a dialog raised by [`SessionEvent::PermissionRequested`].
    ///
    /// `chosen_index` is a position in the options as presented. An index the
    /// translator cannot resolve cancels the request rather than selecting
    /// some other option.
    AnswerPermission {
        question_id: String,
        chosen_index: usize,
    },
}

/// A running agent session.
///
/// Dropping this closes the command channel, which ends the session and shuts
/// down its runtime.
pub struct Session {
    commands: UnboundedSender<SessionCommand>,
    /// Kept so the runtime outlives the session rather than shutting down as
    /// soon as `start` returns.
    _runtime: tokio::runtime::Runtime,
}

impl Session {
    /// Starts `command` as an agent and connects to it.
    ///
    /// `env` is applied to the agent process. Adapters use it to locate the
    /// agent they drive, which matters because an adapter fetched by npm puts
    /// its own bundled copy first on `PATH`.
    ///
    /// `resume` names a session the agent already has, from an earlier run of
    /// this program. Resuming continues that session rather than replaying it:
    /// the conversation it produced is already on screen, restored from disk,
    /// so replaying would show everything a second time.
    ///
    /// Returns the session and the channel its events arrive on. The agent is
    /// spawned on the session's own runtime, so this does not block beyond
    /// creating that runtime.
    pub fn start(
        command: &str,
        env: &[(String, String)],
        cwd: std::path::PathBuf,
        task_id: TaskId,
        resume: Option<String>,
    ) -> anyhow::Result<(Self, UnboundedReceiver<SessionEvent>)> {
        // The command arrives as a shell-style string, so it is split the way
        // a shell would before becoming a launch configuration. Building the
        // configuration by hand is what allows the environment to be attached.
        let mut parts = shell_words::split(command.trim())?.into_iter();
        let program = parts
            .next()
            .ok_or_else(|| anyhow::anyhow!("no agent command was given"))?;
        let config = AcpAgentConfig::new(program)
            .args(parts)
            .envs(env.iter().cloned());
        let agent = AcpAgent::new(config);
        // One worker is enough: the session is a single JSON-RPC conversation
        // over a pipe, not a workload that parallelises.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;

        let (command_tx, command_rx) = unbounded_channel();
        let (event_tx, event_rx) = unbounded_channel();

        runtime.spawn(run_session(agent, cwd, task_id, resume, command_rx, event_tx));

        Ok((
            Self {
                commands: command_tx,
                _runtime: runtime,
            },
            event_rx,
        ))
    }

    /// Sends a command to the session.
    ///
    /// Fails once the session has ended, which is how a caller learns that a
    /// prompt or an answer arrived too late to be acted on.
    pub fn send(&self, command: SessionCommand) -> anyhow::Result<()> {
        self.commands
            .send(command)
            .map_err(|_| anyhow::anyhow!("the agent session has ended"))
    }
}

/// Runs one session to completion on the background runtime.
async fn run_session(
    agent: AcpAgent,
    cwd: std::path::PathBuf,
    task_id: TaskId,
    resume: Option<String>,
    commands: UnboundedReceiver<SessionCommand>,
    events: UnboundedSender<SessionEvent>,
) {
    let translator = Arc::new(Mutex::new(Translator::new(task_id)));
    let commands = Arc::new(tokio::sync::Mutex::new(commands));

    let update_translator = Arc::clone(&translator);
    let update_events = events.clone();
    let permission_translator = Arc::clone(&translator);
    let permission_events = events.clone();
    let permission_commands = Arc::clone(&commands);
    let turn_events = events.clone();
    let started_events = events.clone();

    let outcome = agent_client_protocol::Client
        .builder()
        .name("anvil")
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                let actions = lock(&update_translator).translate(&notification.update);
                if !actions.is_empty() {
                    // A send failure means the UI dropped the receiver, which
                    // is a closed session rather than a protocol error.
                    let _ = update_events.send(SessionEvent::Actions(actions));
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _connection| {
                let question_id = request.tool_call.tool_call_id.to_string();
                let actions = lock(&permission_translator).request_permission(&request);

                if actions.is_empty() {
                    // The agent offered nothing to choose between, so there is
                    // no decision the user could make.
                    return responder.respond(
                        lock(&permission_translator).permission_response(&question_id, usize::MAX),
                    );
                }

                let _ = permission_events.send(SessionEvent::PermissionRequested {
                    question_id: question_id.clone(),
                    actions,
                });

                // The agent is blocked until the user decides, so wait for the
                // answer rather than guessing one.
                let chosen = wait_for_answer(&permission_commands, &question_id).await;
                let response = match chosen {
                    Some(index) => {
                        lock(&permission_translator).permission_response(&question_id, index)
                    }
                    // The UI went away before answering. Cancelling releases
                    // the agent instead of leaving it waiting forever.
                    None => {
                        lock(&permission_translator).permission_response(&question_id, usize::MAX)
                    }
                };
                responder.respond(response)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, |connection: ConnectionTo<Agent>| async move {
            connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            // Resuming reuses the id the agent already knows; opening a
            // session asks it for a new one. Either way the id is reported so
            // the next run of this program can ask for the same session.
            let session_id = match resume {
                Some(session_id) => {
                    connection
                        .send_request(ResumeSessionRequest::new(
                            SessionId::from(session_id.clone()),
                            cwd,
                        ))
                        .block_task()
                        .await?;
                    SessionId::from(session_id)
                }
                None => {
                    connection
                        .send_request(NewSessionRequest::new(cwd))
                        .block_task()
                        .await?
                        .session_id
                }
            };
            let _ = started_events.send(SessionEvent::Started {
                session_id: session_id.to_string(),
            });

            // Prompts arrive one at a time and each runs to completion, since
            // an agent handles one turn per session at a time.
            while let Some(command) = lock_async(&commands).await.recv().await {
                let SessionCommand::Prompt(prompt) = command else {
                    // Answers are consumed by the permission handler. One
                    // arriving here belongs to a dialog that is already
                    // resolved, so there is nothing to apply it to.
                    continue;
                };

                connection
                    .send_request(PromptRequest::new(
                        session_id.clone(),
                        vec![ContentBlock::Text(TextContent::new(prompt))],
                    ))
                    .block_task()
                    .await?;

                lock(&translator).end_turn();
                let _ = turn_events.send(SessionEvent::TurnEnded);
            }

            Ok(())
        })
        .await;

    let _ = events.send(SessionEvent::Closed {
        error: outcome.err().map(|error| error.to_string()),
    });
}

/// Waits for the answer to a specific dialog.
///
/// Commands other than the matching answer are discarded: a prompt sent while
/// the agent is blocked cannot be delivered anyway, and an answer to a
/// different dialog belongs to one that is already resolved.
async fn wait_for_answer(
    commands: &Arc<tokio::sync::Mutex<UnboundedReceiver<SessionCommand>>>,
    question_id: &str,
) -> Option<usize> {
    let mut commands = commands.lock().await;
    while let Some(command) = commands.recv().await {
        if let SessionCommand::AnswerPermission {
            question_id: answered,
            chosen_index,
        } = command
            && answered == question_id
        {
            return Some(chosen_index);
        }
    }
    None
}

/// Locks the translator, treating a poisoned lock as unrecoverable.
///
/// The translator is only touched by these handlers, so a poisoned lock means
/// one of them panicked and the session's rendering state is already suspect.
fn lock(translator: &Arc<Mutex<Translator>>) -> std::sync::MutexGuard<'_, Translator> {
    translator
        .lock()
        .expect("translator mutex poisoned by a panicking handler")
}

/// Locks the command receiver.
///
/// Separate from [`lock`] because commands are consumed from async contexts
/// where holding a blocking lock across an await would stall the runtime.
async fn lock_async<T>(value: &Arc<tokio::sync::Mutex<T>>) -> tokio::sync::MutexGuard<'_, T> {
    value.lock().await
}
