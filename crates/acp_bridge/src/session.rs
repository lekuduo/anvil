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

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    CancelNotification, ClientCapabilities, ContentBlock, ImageContent, InitializeRequest,
    NewSessionRequest, PromptRequest, RequestPermissionRequest, ResourceLink, ResumeSessionRequest,
    SessionConfigId, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigOptionValue, SessionConfigSelectOptions, SessionId, SessionNotification,
    SessionUpdate, SetSessionConfigOptionRequest, TextContent,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, ConnectionTo, UntypedMessage};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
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
        /// The options as shown. Warp reports a choice by the text the user
        /// picked, so this is what turns an answer back into a position.
        option_labels: Vec<String>,
    },
    /// How full the agent's context window is, as it last reported.
    UsageUpdated { used: u64, size: u64 },
    /// The agent opened its session and named it.
    ///
    /// The id belongs to the agent's own storage, and naming it again in a
    /// later process is what lets a conversation outlive the one it started
    /// in. It arrives before any output, since nothing can be produced until
    /// there is a session to produce it.
    Started {
        session_id: String,
        /// Whether the agent accepts a follow-up into a running turn, through
        /// [`Session::steer`]. Agents advertise it in their handshake.
        steering: bool,
        /// What [`Session::control_goal`] can ask of the agent's goal, as it
        /// advertised: "set", "clear", and for some "pause" and "resume".
        /// Empty for an agent without goals.
        goal_actions: Vec<String>,
        /// Why the session asked to be resumed could not be, when it couldn't. This session is
        /// then a new one, and the agent remembers nothing of the conversation before it.
        resume_failure: Option<String>,
    },
    /// The agent refused a prompt, with the reason it gave. The turn still ends with
    /// [`SessionEvent::TurnEnded`], and the session stays open for the next one.
    PromptFailed { error: String },
    /// The commands the agent answers to, as it last reported them.
    ///
    /// Agents own a command vocabulary of their own — `/model`, `/compact`
    /// and so on — and announce it rather than being asked. Knowing it is
    /// what lets a command typed in the agent's conversation reach the agent
    /// instead of the surrounding application, which has commands by the
    /// same names meaning different things.
    CommandsAvailable { commands: Vec<AgentCommand> },
    /// The settings the agent exposes, as it last reported them.
    SettingsAvailable { settings: Vec<AgentSetting> },
    /// The agent refused to change a setting.
    SettingFailed { error: String },
    /// The prompt finished. The agent is idle but the session is still open.
    TurnEnded,
    /// The agent answered a [`Session::steer`]. Steers are answered in the
    /// order they were sent.
    Steered { outcome: SteerOutcome },
    /// The agent's goal changed: set, progressed, paused, met, or cleared.
    GoalChanged { goal: Option<GoalSnapshot> },
    /// The agent refused a [`Session::control_goal`].
    GoalControlFailed { error: String },
    /// The session ended and no further events will arrive.
    ///
    /// Carries a message when it ended in failure. A session that ends while
    /// a turn is in flight leaves the conversation unfinished, so the UI needs
    /// to know rather than waiting indefinitely.
    Closed { error: Option<String> },
}

/// A setting the agent exposes, with the values it accepts.
///
/// Agents choose their own model, reasoning level and permission mode, and
/// describe the choices rather than being told what they are. Rendering what
/// the agent reports is what makes a model picker show that agent's models
/// instead of some other list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSetting {
    pub id: String,
    /// What the setting is called, e.g. "Model".
    pub name: String,
    pub description: Option<String>,
    /// What the setting is for, as the agent classified it: "model", "mode",
    /// "thought_level", "model_config", or whatever else it reports.
    pub category: String,
    pub current_value: String,
    pub choices: Vec<AgentSettingChoice>,
}

/// One value a setting accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSettingChoice {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
}

/// A command the agent answers to, as it described itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCommand {
    pub name: String,
    pub description: String,
}

/// Something attached to a prompt.
#[derive(Debug, Clone)]
pub enum PromptAttachment {
    /// An image held in memory, such as a pasted screenshot.
    Image {
        name: String,
        /// Base64-encoded image data.
        data: String,
        mime_type: String,
    },
    /// A file on this machine. The agent runs here too, so it is given the
    /// path to read rather than a copy of the contents.
    File {
        name: String,
        path: std::path::PathBuf,
        mime_type: Option<String>,
    },
}

/// What became of a follow-up sent into a running turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerOutcome {
    /// It joined the turn; its output arrives with the turn's.
    Injected,
    /// The turn had already ended, so nothing was sent. It has to be asked as
    /// a prompt of its own.
    PromptRequired,
    /// The turn had already ended and the agent started a new one for it on
    /// its own. That turn's end is never reported.
    StartedNewTurn,
    /// It was not delivered.
    Failed(String),
}

/// The objective an agent keeps working toward across turns, and how far it
/// has got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalSnapshot {
    pub objective: String,
    /// "active", "paused", "blocked", "limited" or "complete".
    pub status: String,
    pub iterations: Option<u64>,
    pub tokens_used: Option<u64>,
    pub token_budget: Option<u64>,
}

/// What this client can show beyond the protocol's baseline.
///
/// `subagent-transcript` asks Claude Code for its subagents' prose as well as
/// their tool calls, so their progress cards can say what each is doing.
fn client_capabilities() -> ClientCapabilities {
    let mut meta = serde_json::Map::new();
    meta.insert(
        "subagent-transcript".to_owned(),
        serde_json::Value::Bool(true),
    );
    ClientCapabilities::new()
        .terminal(cfg!(not(target_family = "wasm")))
        .meta(meta)
}

/// Reads a goal from the `_meta` of a session info update.
///
/// Returns `None` when the update says nothing about the goal, and
/// `Some(None)` when it says the goal was cleared.
pub fn goal_update(
    meta: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Option<Option<GoalSnapshot>> {
    let goal = meta?.get("goal")?;
    if goal.is_null() {
        return Some(None);
    }
    let objective = goal.get("objective")?.as_str()?.trim().to_owned();
    let number = |key: &str| goal.get(key).and_then(serde_json::Value::as_u64);
    Some(Some(GoalSnapshot {
        objective,
        status: goal
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("active")
            .to_owned(),
        iterations: number("iterations"),
        tokens_used: number("tokensUsed"),
        token_budget: number("tokenBudget"),
    }))
}

/// The goal actions an agent's handshake advertises.
pub fn advertised_goal_actions(
    meta: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Vec<String> {
    meta.and_then(|meta| meta.get("goal"))
        .filter(|goal| {
            goal.get("controlMethod")
                .and_then(serde_json::Value::as_str)
                == Some(GOAL_CONTROL_METHOD)
        })
        .and_then(|goal| goal.get("actions"))
        .and_then(serde_json::Value::as_array)
        .map(|actions| {
            actions
                .iter()
                .filter_map(|action| action.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The extension method an agent's goal is changed with.
const GOAL_CONTROL_METHOD: &str = "_session/goal";

/// The extension method a follow-up is sent into a running turn with.
const STEER_METHOD: &str = "_session/steering";

/// Marks that no prompt is running, for the cancel task to tell a stale prompt from a live one.
const NO_PROMPT: u64 = 0;

/// When a cancel is sent again, after the first, while the prompt it targets is still running.
const CANCEL_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];

/// How long after the last cancel a prompt may keep running before it is abandoned.
const CANCEL_GIVE_UP_AFTER: Duration = Duration::from_secs(3);

/// Resolves once the cancel task gives up on prompt `target`; never resolves otherwise.
async fn wait_until_abandoned(abandoned: &mut tokio::sync::watch::Receiver<u64>, target: u64) {
    loop {
        if *abandoned.borrow_and_update() == target {
            return;
        }
        if abandoned.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Whether an agent's handshake says it accepts [`STEER_METHOD`].
pub fn advertises_steering(meta: Option<&serde_json::Map<String, serde_json::Value>>) -> bool {
    meta.and_then(|meta| meta.get("steering"))
        .and_then(|steering| steering.get("supported"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// Reads an agent's answer to [`STEER_METHOD`].
pub fn steer_outcome(response: &serde_json::Value) -> SteerOutcome {
    match response.get("outcome").and_then(serde_json::Value::as_str) {
        Some("injected") => SteerOutcome::Injected,
        Some("promptRequired") => SteerOutcome::PromptRequired,
        Some("startedNewTurn") => SteerOutcome::StartedNewTurn,
        Some(other) => SteerOutcome::Failed(format!("the agent answered {other}")),
        None => SteerOutcome::Failed(format!("unexpected answer: {response}")),
    }
}

/// A follow-up for the running turn.
#[derive(Debug)]
struct Steer {
    text: String,
    attachments: Vec<PromptAttachment>,
}

/// Something the UI asks of a running session.
#[derive(Debug)]
pub enum SessionCommand {
    /// Send a prompt to the agent.
    Prompt {
        text: String,
        attachments: Vec<PromptAttachment>,
    },
    /// Change one of the agent's own settings.
    SetSetting { id: String, value: String },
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
    /// Separate from `commands`: those are read one at a time between turns,
    /// and a request to stop has to reach the agent during one.
    cancels: UnboundedSender<()>,
    /// Separate for the same reason: a follow-up joins the turn that is
    /// running, so it cannot wait for that turn to end.
    steers: UnboundedSender<Steer>,
    /// Separate again: pausing or clearing a goal is meant to take effect
    /// while the turn pursuing it runs.
    goal_controls: UnboundedSender<String>,
    /// Where each open permission dialog waits for its answer, by question id. Answers bypass
    /// `commands` because a dialog can open between turns, while the turn loop is reading
    /// `commands` itself and would take the answer — or the next prompt — for its own.
    permission_answers: PermissionAnswers,
    /// Kept so the runtime outlives the session rather than shutting down as
    /// soon as `start` returns.
    _runtime: tokio::runtime::Runtime,
    #[cfg(not(target_family = "wasm"))]
    terminals: crate::terminal::TerminalHost,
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
        let (cancel_tx, cancel_rx) = unbounded_channel();
        let (steer_tx, steer_rx) = unbounded_channel();
        let (goal_tx, goal_rx) = unbounded_channel();
        let (event_tx, event_rx) = unbounded_channel();
        let permission_answers = PermissionAnswers::default();

        #[cfg(not(target_family = "wasm"))]
        let terminals = crate::terminal::TerminalHost::new(cwd.clone());
        runtime.spawn(run_session(
            agent,
            cwd,
            task_id,
            resume,
            SessionChannels {
                commands: command_rx,
                cancels: cancel_rx,
                steers: steer_rx,
                goal_controls: goal_rx,
                permission_answers: permission_answers.clone(),
                events: event_tx,
                #[cfg(not(target_family = "wasm"))]
                terminals: terminals.clone(),
            },
        ));

        Ok((
            Self {
                commands: command_tx,
                cancels: cancel_tx,
                steers: steer_tx,
                goal_controls: goal_tx,
                permission_answers,
                _runtime: runtime,
                #[cfg(not(target_family = "wasm"))]
                terminals,
            },
            event_rx,
        ))
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn terminal(&self, id: &str) -> Option<crate::terminal::TerminalHandle> {
        self.terminals.get(id)
    }

    /// Sends a command to the session.
    ///
    /// Fails once the session has ended, which is how a caller learns that a
    /// prompt or an answer arrived too late to be acted on.
    pub fn send(&self, command: SessionCommand) -> anyhow::Result<()> {
        if let SessionCommand::AnswerPermission {
            question_id,
            chosen_index,
        } = command
        {
            // No waiter means the dialog was already resolved, or the session has ended.
            if let Some(waiter) = self
                .permission_answers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&question_id)
            {
                let _ = waiter.send(chosen_index);
            }
            return Ok(());
        }
        self.commands
            .send(command)
            .map_err(|_| anyhow::anyhow!("the agent session has ended"))
    }

    /// Asks the agent to stop the turn it is running. The turn then ends as
    /// any other does, with [`SessionEvent::TurnEnded`].
    pub fn cancel(&self) -> anyhow::Result<()> {
        self.cancels
            .send(())
            .map_err(|_| anyhow::anyhow!("the agent session has ended"))
    }

    /// Sends `text` into the turn the agent is running, for an agent that
    /// advertised steering. The answer arrives as [`SessionEvent::Steered`].
    pub fn steer(&self, text: String, attachments: Vec<PromptAttachment>) -> anyhow::Result<()> {
        self.steers
            .send(Steer { text, attachments })
            .map_err(|_| anyhow::anyhow!("the agent session has ended"))
    }

    /// Asks the agent to `action` its goal — "pause" or "clear" — at once,
    /// whether or not a turn is running. A refusal arrives as
    /// [`SessionEvent::GoalControlFailed`]; the result as
    /// [`SessionEvent::GoalChanged`].
    ///
    /// Setting or resuming a goal starts the agent working, so those are sent
    /// as the `/goal` prompt instead, where the turn they start is followed.
    pub fn control_goal(&self, action: &str) -> anyhow::Result<()> {
        self.goal_controls
            .send(action.to_owned())
            .map_err(|_| anyhow::anyhow!("the agent session has ended"))
    }
}

/// Open permission dialogs and the senders their answers go to.
type PermissionAnswers = Arc<Mutex<HashMap<String, oneshot::Sender<usize>>>>;

struct SessionChannels {
    commands: UnboundedReceiver<SessionCommand>,
    cancels: UnboundedReceiver<()>,
    steers: UnboundedReceiver<Steer>,
    goal_controls: UnboundedReceiver<String>,
    permission_answers: PermissionAnswers,
    events: UnboundedSender<SessionEvent>,
    #[cfg(not(target_family = "wasm"))]
    terminals: crate::terminal::TerminalHost,
}

/// Runs one session to completion on the background runtime.
async fn run_session(
    agent: AcpAgent,
    cwd: std::path::PathBuf,
    task_id: TaskId,
    resume: Option<String>,
    channels: SessionChannels,
) {
    let SessionChannels {
        commands,
        mut cancels,
        mut steers,
        mut goal_controls,
        permission_answers,
        events,
        #[cfg(not(target_family = "wasm"))]
        terminals,
    } = channels;
    let translator = Arc::new(Mutex::new(Translator::new(task_id)));
    let commands = Arc::new(tokio::sync::Mutex::new(commands));

    let update_translator = Arc::clone(&translator);
    #[cfg(not(target_family = "wasm"))]
    let update_terminals = terminals.clone();
    let update_events = events.clone();
    let permission_translator = Arc::clone(&translator);
    let permission_events = events.clone();
    let permission_waiters = Arc::clone(&permission_answers);
    let turn_events = events.clone();
    let started_events = events.clone();
    let steer_events = events.clone();
    let goal_events = events.clone();

    let builder = agent_client_protocol::Client
        .builder()
        .name("anvil")
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                // The agent changes its own settings too — leaving plan mode
                // when a plan is accepted, for one — and reports the result.
                if let SessionUpdate::ConfigOptionUpdate(update) = &notification.update {
                    let settings: Vec<_> = update
                        .config_options
                        .iter()
                        .filter_map(describe_setting)
                        .collect();
                    if !settings.is_empty() {
                        let _ = update_events.send(SessionEvent::SettingsAvailable { settings });
                    }
                }
                if let SessionUpdate::SessionInfoUpdate(info) = &notification.update
                    && let Some(goal) = goal_update(info.meta.as_ref())
                {
                    let _ = update_events.send(SessionEvent::GoalChanged { goal });
                }
                if let SessionUpdate::UsageUpdate(usage) = &notification.update {
                    let _ = update_events.send(SessionEvent::UsageUpdated {
                        used: usage.used,
                        size: usage.size,
                    });
                }
                if let SessionUpdate::AvailableCommandsUpdate(update) = &notification.update {
                    let _ = update_events.send(SessionEvent::CommandsAvailable {
                        commands: update
                            .available_commands
                            .iter()
                            .map(|command| AgentCommand {
                                name: command.name.clone(),
                                description: command.description.clone(),
                            })
                            .collect(),
                    });
                }
                let mut actions = lock(&update_translator).translate(&notification.update);
                #[cfg(not(target_family = "wasm"))]
                {
                    if matches!(
                        &notification.update,
                        SessionUpdate::ToolCall(_) | SessionUpdate::ToolCallUpdate(_)
                    ) {
                        let ids = lock(&update_translator).terminal_ids();
                        for id in ids {
                            if let Some(handle) = update_terminals.get(&id) {
                                actions.extend(lock(&update_translator).terminal_output(
                                    &id,
                                    handle.presentation_snapshot().presentation(),
                                ));
                            }
                        }
                    }
                }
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
            async move |request: RequestPermissionRequest, responder, connection| {
                let question_id = crate::permission_question_id(&request);
                let actions = lock(&permission_translator).request_permission(&request);

                if actions.is_empty() {
                    // The agent offered nothing to choose between, so there is
                    // no decision the user could make.
                    return responder.respond(
                        lock(&permission_translator).permission_response(&question_id, usize::MAX),
                    );
                }

                // Registered before the dialog is shown, so its answer always has somewhere to go.
                let (answer_tx, answer_rx) = oneshot::channel();
                permission_waiters
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(question_id.clone(), answer_tx);
                let _ = permission_events.send(SessionEvent::PermissionRequested {
                    question_id: question_id.clone(),
                    actions,
                    option_labels: request
                        .options
                        .iter()
                        .map(|option| option.name.clone())
                        .collect(),
                });

                // Waited for off the event loop: while a handler runs the connection takes in
                // nothing else, so one unanswered dialog would hold back the agent's output, every
                // other subagent's dialog, and the end of the turn.
                let translator = Arc::clone(&permission_translator);
                connection.spawn(async move {
                    // The UI going away before answering cancels, releasing the agent instead of
                    // leaving it waiting forever.
                    let index = answer_rx.await.unwrap_or(usize::MAX);
                    let response = lock(&translator).permission_response(&question_id, index);
                    // An error here would shut the whole connection down; a reply that cannot be
                    // sent means it is already going away.
                    let _ = responder.respond(response);
                    Ok(())
                })
            },
            agent_client_protocol::on_receive_request!(),
        );
    #[cfg(not(target_family = "wasm"))]
    let builder = {
        use agent_client_protocol::schema::v1::{
            CreateTerminalRequest, CreateTerminalResponse, KillTerminalRequest,
            KillTerminalResponse, ReleaseTerminalRequest, ReleaseTerminalResponse,
            TerminalOutputRequest, WaitForTerminalExitRequest, WaitForTerminalExitResponse,
        };
        let create_host = terminals.clone();
        let output_host = terminals.clone();
        let kill_host = terminals.clone();
        let release_host = terminals.clone();
        let wait_host = terminals.clone();
        let release_translator = translator.clone();
        let release_events = events.clone();
        builder
            .on_receive_request(
                async move |request: CreateTerminalRequest, responder, _connection| {
                    let host = create_host.clone();
                    let result = tokio::task::spawn_blocking(move || host.create(request))
                        .await
                        .map_err(|error| anyhow::anyhow!(error))
                        .and_then(|result| result)
                        .map(CreateTerminalResponse::new)
                        .map_err(terminal_error);
                    responder.respond_with_result(result)
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: TerminalOutputRequest, responder, _connection| {
                    let result = output_host
                        .request_terminal(
                            &request.session_id.to_string(),
                            &request.terminal_id.to_string(),
                        )
                        .map(|terminal| terminal.snapshot().response())
                        .map_err(terminal_error);
                    responder.respond_with_result(result)
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: KillTerminalRequest, responder, _connection| {
                    let result = kill_host
                        .request_terminal(
                            &request.session_id.to_string(),
                            &request.terminal_id.to_string(),
                        )
                        .and_then(|terminal| terminal.kill())
                        .map(|()| KillTerminalResponse::new())
                        .map_err(terminal_error);
                    responder.respond_with_result(result)
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: WaitForTerminalExitRequest, responder, connection| {
                    let terminal = match wait_host.request_terminal(
                        &request.session_id.to_string(),
                        &request.terminal_id.to_string(),
                    ) {
                        Ok(terminal) => terminal,
                        Err(error) => {
                            return responder.respond_with_result(Err(terminal_error(error)));
                        }
                    };
                    // A command can run for minutes, and the request that would kill it can only be
                    // taken in once this handler returns, so the wait happens beside the loop.
                    connection.spawn(async move {
                        let result = terminal.wait().await.map(WaitForTerminalExitResponse::new);
                        let _ = responder.respond_with_result(result.map_err(terminal_error));
                        Ok(())
                    })
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: ReleaseTerminalRequest, responder, connection| {
                    let id = request.terminal_id.to_string();
                    let terminal =
                        match release_host.request_terminal(&request.session_id.to_string(), &id) {
                            Ok(terminal) => terminal,
                            Err(error) => {
                                return responder.respond_with_result(Err(terminal_error(error)));
                            }
                        };
                    let result = release_host.release(&id);
                    let translator = release_translator.clone();
                    let events = release_events.clone();
                    // The wait for the command's last output stays off the event loop, like every
                    // other wait on a command.
                    connection.spawn(async move {
                        let _ =
                            tokio::time::timeout(std::time::Duration::from_secs(2), terminal.wait())
                                .await;
                        let actions = lock(&translator)
                            .terminal_output(&id, terminal.snapshot().presentation());
                        if !actions.is_empty() {
                            let _ = events.send(SessionEvent::Actions(actions));
                        }
                        let result = result.map(|()| ReleaseTerminalResponse::new());
                        let _ = responder.respond_with_result(result.map_err(terminal_error));
                        Ok(())
                    })
                },
                agent_client_protocol::on_receive_request!(),
            )
    };
    #[cfg(not(target_family = "wasm"))]
    let connection_terminals = terminals.clone();
    let outcome = builder
        .connect_with(agent, |connection: ConnectionTo<Agent>| async move {
            #[cfg(not(target_family = "wasm"))]
            let _terminal_monitor = {
                let terminals = connection_terminals.clone();
                let translator = translator.clone();
                let events = turn_events.clone();
                TerminalMonitor(tokio::spawn(async move {
                    let mut interval = tokio::time::interval(std::time::Duration::from_millis(250));
                    loop {
                        interval.tick().await;
                        for (id, snapshot) in terminals.changes() {
                            let actions =
                                lock(&translator).terminal_output(&id, snapshot.presentation());
                            if !actions.is_empty() {
                                let _ = events.send(SessionEvent::Actions(actions));
                            }
                        }
                    }
                }))
            };

            let initialized = connection
                .send_request(
                    InitializeRequest::new(ProtocolVersion::V1)
                        .client_capabilities(client_capabilities()),
                )
                .block_task()
                .await?;
            let accepts_images = initialized.agent_capabilities.prompt_capabilities.image;
            let steering = advertises_steering(initialized.meta.as_ref());
            let goal_actions = advertised_goal_actions(initialized.meta.as_ref());
            // Resuming reuses the id the agent already knows; opening a
            // session asks it for a new one. Either way the id is reported so
            // the next run of this program can ask for the same session.
            //
            // A session the agent can no longer resume — pruned from its storage, or an agent
            // that doesn't resume at all — is replaced by a new one rather than ending the
            // conversation, which would leave every later question unanswered.
            let resumable = initialized
                .agent_capabilities
                .session_capabilities
                .resume
                .is_some();
            let resumed = match resume {
                Some(session_id) if resumable => Some(
                    connection
                        .send_request(ResumeSessionRequest::new(
                            SessionId::from(session_id.clone()),
                            cwd.clone(),
                        ))
                        .block_task()
                        .await
                        .map(|response| (SessionId::from(session_id), response.config_options))
                        .map_err(|error| error.to_string()),
                ),
                Some(_) => Some(Err("the agent cannot resume sessions".to_owned())),
                None => None,
            };
            let (session_id, config_options, resume_failure) = match resumed {
                Some(Ok((session_id, config_options))) => (session_id, config_options, None),
                not_resumed => {
                    let response = connection
                        .send_request(NewSessionRequest::new(cwd))
                        .block_task()
                        .await?;
                    (
                        response.session_id,
                        response.config_options,
                        not_resumed.and_then(Result::err),
                    )
                }
            };
            #[cfg(not(target_family = "wasm"))]
            connection_terminals.bind(&session_id.to_string());
            if let Some(options) = config_options {
                let settings: Vec<_> = options.iter().filter_map(describe_setting).collect();
                if !settings.is_empty() {
                    let _ = started_events.send(SessionEvent::SettingsAvailable { settings });
                }
            }
            let _ = started_events.send(SessionEvent::Started {
                session_id: session_id.to_string(),
                steering,
                goal_actions,
                resume_failure,
            });

            // Stopping is a notification the agent acts on mid-turn, so it is
            // sent from its own task rather than waiting behind the prompt.
            //
            // A cancel can arrive before the agent has registered the prompt it is meant for, and
            // an agent that misses it never ends the turn, leaving the conversation stuck. So it is
            // sent again a little later while that same prompt is still running — never once a
            // newer prompt has started, which the repeat would otherwise stop.
            //
            // An agent can also ignore every cancel — one busy with a turn of its own never answers
            // the prompt queued behind it — and prompts run one at a time, so that would block
            // every later question too. A prompt still running a while after the last cancel is
            // abandoned.
            let running_prompt = Arc::new(AtomicU64::new(NO_PROMPT));
            let (abandon_prompt, abandoned_prompt) = tokio::sync::watch::channel(NO_PROMPT);
            let cancel_connection = connection.clone();
            let cancel_session = session_id.clone();
            let cancel_target = running_prompt.clone();
            tokio::spawn(async move {
                while cancels.recv().await.is_some() {
                    let send = {
                        let connection = cancel_connection.clone();
                        let session = cancel_session.clone();
                        move || {
                            let _ = connection
                                .send_notification(CancelNotification::new(session.clone()));
                        }
                    };
                    send();
                    let target = cancel_target.load(Ordering::SeqCst);
                    if target == NO_PROMPT {
                        continue;
                    }
                    let running = cancel_target.clone();
                    let abandon = abandon_prompt.clone();
                    tokio::spawn(async move {
                        for delay in CANCEL_RETRY_DELAYS {
                            tokio::time::sleep(delay).await;
                            if running.load(Ordering::SeqCst) != target {
                                return;
                            }
                            send();
                        }
                        tokio::time::sleep(CANCEL_GIVE_UP_AFTER).await;
                        if running.load(Ordering::SeqCst) == target {
                            let _ = abandon.send(target);
                        }
                    });
                }
            });

            // Follow-ups are sent from their own task for the same reason, one
            // at a time so their answers come back in the order they were
            // asked. An agent that has nothing running is asked to hand a
            // follow-up back rather than start a turn nobody waits on.
            let steer_connection = connection.clone();
            let steer_session = session_id.clone();
            tokio::spawn(async move {
                while let Some(Steer { text, attachments }) = steers.recv().await {
                    let params = serde_json::json!({
                        "sessionId": steer_session.to_string(),
                        "prompt": prompt_blocks(text, attachments, accepts_images),
                        "_meta": { "steering": { "idleBehavior": "promptRequired" } },
                    });
                    let outcome = match UntypedMessage::new(STEER_METHOD, params) {
                        Ok(request) => {
                            match steer_connection.send_request(request).block_task().await {
                                Ok(response) => steer_outcome(&response),
                                Err(error) => SteerOutcome::Failed(error.to_string()),
                            }
                        }
                        Err(error) => SteerOutcome::Failed(error.to_string()),
                    };
                    let _ = steer_events.send(SessionEvent::Steered { outcome });
                }
            });

            let goal_connection = connection.clone();
            let goal_session = session_id.clone();
            tokio::spawn(async move {
                while let Some(action) = goal_controls.recv().await {
                    let params = serde_json::json!({
                        "sessionId": goal_session.to_string(),
                        "action": action,
                    });
                    let result = match UntypedMessage::new(GOAL_CONTROL_METHOD, params) {
                        Ok(request) => goal_connection
                            .send_request(request)
                            .block_task()
                            .await
                            .map(|_| ())
                            .map_err(|error| error.to_string()),
                        Err(error) => Err(error.to_string()),
                    };
                    if let Err(error) = result {
                        let _ = goal_events.send(SessionEvent::GoalControlFailed {
                            error: format!("could not {action} the goal: {error}"),
                        });
                    }
                }
            });

            // Prompts arrive one at a time and each runs to completion, since
            // an agent handles one turn per session at a time.
            let mut next_prompt = NO_PROMPT;
            // Commands that arrived while a prompt ran and have to wait for it.
            let mut waiting = VecDeque::new();
            loop {
                // The receiver is locked only while waiting for the next command, never while one
                // runs; a `while let` on the guard would hold it through the loop body.
                let next = match waiting.pop_front() {
                    Some(command) => Some(command),
                    None => lock_async(&commands).await.recv().await,
                };
                let Some(command) = next else {
                    break;
                };
                let (text, attachments) = match command {
                    SessionCommand::Prompt { text, attachments } => (text, attachments),
                    SessionCommand::SetSetting { id, value } => {
                        change_setting(&connection, &session_id, id, value, &turn_events).await;
                        continue;
                    }
                    // `Session::send` hands answers straight to the dialog waiting on them.
                    SessionCommand::AnswerPermission { .. } => continue,
                };

                // A refused prompt — a usage limit, an expired login — ends that turn, not the
                // session: the next question may well succeed, and the reason is the user's to
                // read rather than the log's.
                next_prompt += 1;
                running_prompt.store(next_prompt, Ordering::SeqCst);
                let request = connection
                    .send_request(PromptRequest::new(
                        session_id.clone(),
                        prompt_blocks(text, attachments, accepts_images),
                    ))
                    .block_task();
                let mut abandoned = abandoned_prompt.clone();
                let abandoned = wait_until_abandoned(&mut abandoned, next_prompt);
                tokio::pin!(request, abandoned);
                let mut accepts_commands = true;
                let answer = loop {
                    let command = async { lock_async(&commands).await.recv().await };
                    tokio::select! {
                        answer = &mut request => break Some(answer),
                        () = &mut abandoned => break None,
                        command = command, if accepts_commands => match command {
                            // A turn can run for many minutes, and its model or permissions are
                            // changed because of what it is doing now.
                            Some(SessionCommand::SetSetting { id, value }) => {
                                let connection = connection.clone();
                                let session_id = session_id.clone();
                                let events = turn_events.clone();
                                tokio::spawn(async move {
                                    change_setting(&connection, &session_id, id, value, &events)
                                        .await;
                                });
                            }
                            Some(command) => waiting.push_back(command),
                            None => accepts_commands = false,
                        },
                    }
                };
                running_prompt.store(NO_PROMPT, Ordering::SeqCst);
                match answer {
                    Some(Ok(_)) => {}
                    Some(Err(error)) => {
                        let _ = turn_events.send(SessionEvent::PromptFailed {
                            error: describe_error(&error),
                        });
                    }
                    None => {
                        let _ = turn_events.send(SessionEvent::PromptFailed {
                            error: "The agent did not stop when asked to, so the turn was ended \
                                    here. It may still be busy; if it does not answer the next \
                                    question, start a new conversation."
                                .to_owned(),
                        });
                    }
                }

                #[cfg(not(target_family = "wasm"))]
                let terminal_ids = lock(&translator).terminal_ids();
                #[cfg(not(target_family = "wasm"))]
                for id in terminal_ids {
                    if let Some(terminal) = connection_terminals.get(&id) {
                        let actions = lock(&translator)
                            .terminal_output(&id, terminal.snapshot().presentation());
                        if !actions.is_empty() {
                            let _ = turn_events.send(SessionEvent::Actions(actions));
                        }
                    }
                }
                lock(&translator).end_turn();
                let _ = turn_events.send(SessionEvent::TurnEnded);
            }

            Ok(())
        })
        .await;

    #[cfg(not(target_family = "wasm"))]
    terminals.shutdown();
    let _ = events.send(SessionEvent::Closed {
        error: outcome.err().map(|error| error.to_string()),
    });
}

/// Asks the agent to change one of its settings, and reports the settings it then has.
///
/// Those are what it actually set, which can differ from what was asked. A refusal is reported
/// rather than ending the session.
async fn change_setting(
    connection: &ConnectionTo<Agent>,
    session_id: &SessionId,
    id: String,
    value: String,
    events: &UnboundedSender<SessionEvent>,
) {
    let result = connection
        .send_request(SetSessionConfigOptionRequest::new(
            session_id.clone(),
            SessionConfigId::from(id.clone()),
            SessionConfigOptionValue::value_id(value.clone()),
        ))
        .block_task()
        .await;
    match result {
        Ok(response) => {
            let settings: Vec<_> = response
                .config_options
                .iter()
                .filter_map(describe_setting)
                .collect();
            if !settings.is_empty() {
                let _ = events.send(SessionEvent::SettingsAvailable { settings });
            }
        }
        Err(error) => {
            let _ = events.send(SessionEvent::SettingFailed {
                error: format!("could not set {id} to {value}: {error}"),
            });
        }
    }
}

/// The content of a prompt: the text, then each attachment.
///
/// Every agent accepts links to files, so a file is sent as one. An image is
/// sent as an image only to an agent that said it reads them; any other agent
/// is told one was left out, so it does not answer as if it had seen it.
pub fn prompt_blocks(
    text: String,
    attachments: Vec<PromptAttachment>,
    accepts_images: bool,
) -> Vec<ContentBlock> {
    let mut blocks = vec![ContentBlock::Text(TextContent::new(text))];
    for attachment in attachments {
        match attachment {
            PromptAttachment::Image {
                data, mime_type, ..
            } if accepts_images => {
                blocks.push(ContentBlock::Image(ImageContent::new(data, mime_type)));
            }
            PromptAttachment::Image { name, .. } => {
                blocks.push(ContentBlock::Text(TextContent::new(format!(
                    "(An image, {name}, was attached but this agent does not accept images.)"
                ))));
            }
            PromptAttachment::File {
                name,
                path,
                mime_type,
            } => {
                // A path with spaces or non-ASCII names has to be escaped to be
                // a URI at all; a relative one cannot be, so it is sent as is.
                let uri = url::Url::from_file_path(&path)
                    .map(|url| url.to_string())
                    .unwrap_or_else(|()| format!("file://{}", path.display()));
                blocks.push(ContentBlock::ResourceLink(
                    ResourceLink::new(name, uri).mime_type(mime_type),
                ));
            }
        }
    }
    blocks
}

/// The most characters of an agent's error shown to the user; some attach whole payloads.
const MAX_ERROR_CHARS: usize = 1000;

/// An agent's error as the user should read it.
///
/// Agents often answer with a generic message and put the real cause — a usage limit, say — in
/// the error's `data`, which the error's own rendering appends. That rendering is kept, minus
/// `data` that only repeats the message, and capped in length.
pub fn describe_error(error: &agent_client_protocol::Error) -> String {
    let repeats_message = error
        .data
        .as_ref()
        .and_then(|data| data.as_str())
        .is_some_and(|data| data.trim() == error.message.trim());
    let text = if repeats_message {
        error.message.clone()
    } else {
        error.to_string()
    };
    match text.char_indices().nth(MAX_ERROR_CHARS) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text,
    }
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

/// Describes one of the agent's settings in terms the UI can render.
///
/// Only single-choice settings are described: those are the ones a menu can
/// present, and they cover the model, reasoning level and permission mode a
/// user would want to change. A setting whose options are grouped is
/// flattened, since the grouping is presentation the menu does not reproduce.
fn describe_setting(option: &SessionConfigOption) -> Option<AgentSetting> {
    let SessionConfigKind::Select(select) = &option.kind else {
        return None;
    };
    let choices = match &select.options {
        SessionConfigSelectOptions::Ungrouped(options) => options.iter().collect::<Vec<_>>(),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| group.options.iter())
            .collect(),
        // A shape added by a later protocol revision: there is nothing here
        // that knows how to present it, so it is left out rather than guessed.
        _ => return None,
    };

    Some(AgentSetting {
        id: option.id.to_string(),
        name: option.name.clone(),
        description: option.description.clone(),
        category: match &option.category {
            Some(SessionConfigOptionCategory::Model) => "model".to_owned(),
            Some(SessionConfigOptionCategory::Mode) => "mode".to_owned(),
            Some(SessionConfigOptionCategory::ModelConfig) => "model_config".to_owned(),
            Some(SessionConfigOptionCategory::ThoughtLevel) => "thought_level".to_owned(),
            Some(SessionConfigOptionCategory::Other(other)) => other.clone(),
            // Uncategorised here as well: a category this build does not know
            // is one it has no particular place for.
            Some(_) | None => String::new(),
        },
        current_value: select.current_value.to_string(),
        choices: choices
            .into_iter()
            .map(|choice| AgentSettingChoice {
                value: choice.value.to_string(),
                name: choice.name.clone(),
                description: choice.description.clone(),
            })
            .collect(),
    })
}

#[cfg(not(target_family = "wasm"))]
fn terminal_error(error: anyhow::Error) -> agent_client_protocol::Error {
    agent_client_protocol::Error::invalid_params().data(error.to_string())
}

impl Drop for Session {
    fn drop(&mut self) {
        #[cfg(not(target_family = "wasm"))]
        self.terminals.shutdown();
    }
}

#[cfg(not(target_family = "wasm"))]
struct TerminalMonitor(tokio::task::JoinHandle<()>);
#[cfg(not(target_family = "wasm"))]
impl Drop for TerminalMonitor {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
