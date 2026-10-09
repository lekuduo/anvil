//! Renders an Agent Client Protocol session in a Warp conversation.
//!
//! Warp's own agent runs server-side and streams client actions down to be
//! applied to a conversation. An ACP agent runs here instead, so this model
//! stands in for that server: it owns the agent session, receives the actions
//! its output translates to, and applies them to the same conversation the
//! native agent would have used.
//!
//! The agent runs on its own Tokio runtime, because the protocol SDK needs
//! one and Warp's models are not `Send`. Everything crossing back is already
//! translated, so nothing here touches an ACP type.

use std::collections::VecDeque;

use acp_bridge::TaskId;
use acp_bridge::session::{Session, SessionCommand, SessionEvent};
use ai::skills::SkillPathOrigin;
use ai_types::AIConversationId;
use tokio::sync::mpsc::UnboundedReceiver;
use warp_cli::agent::Harness;
use warpui::{AppContext, Entity, EntityId, ModelContext, SingletonEntity};

use crate::ai::blocklist::ResponseStreamId;
use crate::ai::blocklist::history_model::BlocklistAIHistoryModel;

#[cfg(test)]
#[path = "acp_session_tests.rs"]
mod tests;

/// How a harness is started as an ACP agent.
///
/// Harnesses speak their own protocols natively; an adapter translates one
/// into ACP. Most ship as npm packages that bundle a copy of the agent they
/// adapt, which is why the agent already on the machine matters here.
struct AcpAdapter {
    /// Executable to look for on `PATH`.
    binary: &'static str,
    /// npm package this adapter is published as.
    package: &'static str,
    /// Where the bundled copy lives, relative to the adapter directory.
    bundled: &'static str,
    /// The agent CLI the adapter drives, if it drives a separate one.
    agent: Option<AdaptedAgent>,
}

/// An agent an adapter runs on top of.
struct AdaptedAgent {
    /// Executable name to look for on `PATH`.
    binary: &'static str,
    /// Environment variable that points the adapter at a specific copy.
    path_var: &'static str,
}

/// What it takes to launch a harness as an ACP agent.
pub(crate) struct AcpLaunch {
    /// Command to run.
    pub(crate) command: String,
    /// Environment to run it with.
    pub(crate) env: Vec<(String, String)>,
    /// What to call this agent in the conversation.
    pub(crate) title: String,
    /// Which harness this starts. Recorded with the session so a later run
    /// asks the same agent: a session id belongs to the agent that issued it.
    pub(crate) harness: Harness,
}

/// The adapter that makes `harness` speak ACP, if one exists.
///
/// Warp's own harness has no adapter: it is not a local process, and reaching
/// it is what the native agent already does.
fn acp_adapter_for(harness: Harness) -> Option<AcpAdapter> {
    match harness {
        Harness::Claude => Some(AcpAdapter {
            binary: "claude-agent-acp",
            package: "@agentclientprotocol/claude-agent-acp",
            bundled: "@agentclientprotocol/claude-agent-acp/dist/index.js",
            agent: Some(AdaptedAgent {
                binary: "claude",
                path_var: "CLAUDE_CODE_EXECUTABLE",
            }),
        }),
        Harness::Codex => Some(AcpAdapter {
            binary: "codex-acp",
            package: "@agentclientprotocol/codex-acp",
            bundled: "@agentclientprotocol/codex-acp/dist/index.js",
            agent: Some(AdaptedAgent {
                binary: "codex",
                path_var: "CODEX_PATH",
            }),
        }),
        // Gemini CLI and OpenCode implement ACP themselves rather than
        // through an adapter, so there is no separate agent to point at.
        Harness::Gemini => Some(AcpAdapter {
            binary: "gemini",
            package: "@google/gemini-cli",
            // Ships no bundled copy; it speaks the protocol itself.
            bundled: "",
            agent: None,
        }),
        Harness::OpenCode => Some(AcpAdapter {
            binary: "opencode",
            package: "opencode-ai",
            bundled: "",
            agent: None,
        }),
        Harness::Oz | Harness::Unknown => None,
    }
}

/// Builds what it takes to start `harness` as an ACP agent.
///
/// Prefers an installed adapter so a user who set one up gets theirs, and
/// otherwise fetches the package with `npx` so the harness works without a
/// separate install step.
///
/// An adapter fetched this way brings its own copy of the agent — several
/// hundred megabytes of it — and npm puts that copy first on `PATH`, so the
/// adapter would run it in preference to the one already installed. When the
/// machine already has the agent, `--omit=optional` skips downloading the
/// platform binaries and the path variable points the adapter at the existing
/// install, which is also the copy the user actually updates.
pub(crate) fn acp_launch_for(harness: Harness) -> Option<AcpLaunch> {
    let adapter = acp_adapter_for(harness)?;
    let installed_agent = adapter
        .agent
        .as_ref()
        .and_then(|agent| resolve_local_executable(agent.binary));

    let env = match (&adapter.agent, &installed_agent) {
        (Some(agent), Some(path)) => vec![(agent.path_var.to_owned(), path.clone())],
        // Without a local copy the adapter has to supply its own, so nothing
        // is pointed anywhere.
        _ => Vec::new(),
    };

    let title = harness_title(harness);

    // The bundled adapter comes first: fetching one on demand makes the
    // feature depend on the user's npm registry reaching the package, which
    // is a network away from working and fails with an error about a
    // dependency version rather than about the agent.
    if let Some(path) = bundled_adapter_path(adapter.bundled) {
        return Some(AcpLaunch {
            command: format!("node {path}"),
            env,
            title,
            harness,
        });
    }

    if let Some(path) = resolve_local_executable(adapter.binary) {
        return Some(AcpLaunch {
            command: path,
            env,
            title,
            harness,
        });
    }

    let omit_bundled_agent = if installed_agent.is_some() {
        "--omit=optional "
    } else {
        ""
    };
    Some(AcpLaunch {
        command: format!("npx --yes {omit_bundled_agent}{}", adapter.package),
        env,
        title,
        harness,
    })
}

/// The name a harness is known by.
fn harness_title(harness: Harness) -> String {
    match harness {
        Harness::Claude => "Claude Code",
        Harness::Codex => "Codex",
        Harness::Gemini => "Gemini",
        Harness::OpenCode => "OpenCode",
        Harness::Oz | Harness::Unknown => "Agent",
    }
    .to_owned()
}

/// The name a harness is selected by, as it is written in a record.
///
/// This is the name the command line accepts rather than the title shown in
/// the conversation, so a record written here reads the same as what a user
/// would type and survives a change to how the agent is presented.
fn harness_name(harness: Harness) -> String {
    <Harness as clap::ValueEnum>::to_possible_value(&harness)
        .map(|value| value.get_name().to_owned())
        .unwrap_or_default()
}

/// The harness a record names, if it is one this build can still start.
pub(crate) fn harness_from_name(name: &str) -> Option<Harness> {
    <Harness as clap::ValueEnum>::from_str(name, /*ignore_case*/ true).ok()
}

/// Locates an adapter shipped with the application.
///
/// Returns nothing for a harness that speaks the protocol itself, and for a
/// build where the adapters were not vendored.
fn bundled_adapter_path(relative: &str) -> Option<String> {
    if relative.is_empty() {
        return None;
    }
    #[cfg(not(target_family = "wasm"))]
    {
        // Development builds run from the repository, where the adapters sit
        // beside the source rather than inside an app bundle.
        let root = std::env::current_exe().ok()?;
        let candidates = [
            root.parent()?.join("vendor/acp-adapters/node_modules"),
            root.parent()?
                .parent()?
                .join("vendor/acp-adapters/node_modules"),
            root.parent()?
                .parent()?
                .parent()?
                .join("vendor/acp-adapters/node_modules"),
        ];
        candidates
            .iter()
            .map(|base| base.join(relative))
            .find(|path| path.exists())
            .map(|path| path.display().to_string())
    }
    #[cfg(target_family = "wasm")]
    {
        None
    }
}

/// Finds `command` on `PATH`, on platforms that have one.
fn resolve_local_executable(command: &str) -> Option<String> {
    #[cfg(not(target_family = "wasm"))]
    {
        warp_util::path::resolve_executable(command).map(|path| path.display().to_string())
    }
    #[cfg(target_family = "wasm")]
    {
        let _ = command;
        None
    }
}

/// Opens a conversation for an agent to render into.
///
/// Returns it along with the task its output belongs to. The task has to come
/// from the conversation rather than being invented, since actions naming an
/// unknown task are rejected and the output silently disappears.
pub(crate) fn open_conversation(
    terminal_surface_id: EntityId,
    ctx: &mut AppContext,
) -> Option<(AIConversationId, TaskId, crate::ai::agent::task::TaskId)> {
    BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
        let conversation_id = history.start_new_conversation(
            terminal_surface_id,
            /*is_autoexecute_override*/ false,
            /*is_viewing_shared_session*/ false,
            // Not a CLI agent transcript: that flag marks a conversation
            // that exists only to anchor a restored terminal snapshot, and it
            // switches the input into a stripped-down mode. This conversation
            // is rendered natively from structured events, so it wants the
            // ordinary agent view.
            /*is_cli_agent_transcript*/
            false,
            ctx,
        );
        let warp_task_id = history
            .conversation(&conversation_id)?
            .get_root_task_id()
            .clone();
        Some((
            conversation_id,
            TaskId(warp_task_id.to_string()),
            warp_task_id,
        ))
    })
}

/// An agent that has been spawned but has no conversation yet.
///
/// Exists so the fallible part of starting a session — spawning the process —
/// can happen outside the model, where a failure can be reported to the user.
pub(crate) struct PendingSession {
    session: Session,
    events: UnboundedReceiver<SessionEvent>,
    /// The message shown as soon as the conversation opens.
    greeting: Vec<warp_multi_agent_api::ClientAction>,
    /// Whether the conversation already has an exchange open for the greeting.
    /// A conversation opened for this agent has one; a forked conversation
    /// does not, and opens its first one when it is first prompted.
    exchange_open: bool,
    /// Which harness this is, and where it was started. Recorded once the
    /// agent names its session, so a later run can continue the same one.
    harness: Harness,
    cwd: std::path::PathBuf,
}

/// One agent session, bound to the conversation it renders into.
pub(crate) struct AcpSessionModel {
    session: Session,
    conversation_id: AIConversationId,
    /// Identifies this session's output to the conversation. Held for the
    /// session's lifetime so every action lands in the same stream.
    stream_id: ResponseStreamId,
    terminal_surface_id: EntityId,
    /// Opens and closes the exchange each turn renders into. Warp refuses new
    /// input while one is open, so a turn has to be closed when the agent
    /// finishes and a fresh one opened for the next question.
    controller: warpui::ModelHandle<crate::ai::blocklist::BlocklistAIController>,
    /// The task every turn's output belongs to.
    task_id: crate::ai::agent::task::TaskId,
    /// Taken while an event is being awaited and put back afterwards, since
    /// the wait happens off the model thread.
    events: Option<UnboundedReceiver<SessionEvent>>,
    /// The dialog currently waiting on the user, if any. Kept so an answer
    /// can be routed back to the request that raised it.
    pending_permission: Option<String>,
    /// Whether an exchange is open for a turn that has not reported its end.
    turn_open: bool,
    /// Questions asked while a turn was running, sent as turns end.
    queued_prompts: VecDeque<String>,
    /// Which harness is running and where, recorded once it names its session.
    harness: Harness,
    cwd: std::path::PathBuf,
}

impl AcpSessionModel {
    /// Starts `command` as an agent.
    ///
    /// Spawning the agent can fail — the command may not exist — so it happens
    /// before the model is created, letting the caller report the failure
    /// rather than owning a model with no session behind it.
    ///
    /// `task_id` names the task the agent's output is added to. It has to be a
    /// task the conversation already has, since actions naming an unknown one
    /// are rejected and the output disappears.
    /// `needs_task` is false when the conversation already has a task to
    /// write into, which is what a forked conversation inherits from its
    /// source.
    /// `resume` names a session this agent already has, from an earlier run of
    /// Warp. The conversation it produced is restored from Warp's own storage,
    /// so the agent continues that session rather than replaying it.
    pub(crate) fn spawn_agent(
        launch: &AcpLaunch,
        task_id: TaskId,
        needs_task: bool,
        cwd: std::path::PathBuf,
        resume: Option<String>,
    ) -> anyhow::Result<PendingSession> {
        // The description titles the conversation, so it names the agent
        // rather than the mechanism that started it.
        // A copy already carries the task its source had; creating one again
        // renumbers it out from under the copy, leaving output nowhere to go.
        let greeting = if needs_task {
            vec![acp_bridge::create_task(&task_id, &launch.title)]
        } else {
            Vec::new()
        };
        let (session, events) = Session::start(
            &launch.command,
            &launch.env,
            cwd.clone(),
            task_id,
            resume,
        )?;
        Ok(PendingSession {
            session,
            events,
            greeting,
            // The callers that ask for a task are the ones that opened a
            // conversation for this agent, and they open its exchange too.
            exchange_open: needs_task,
            harness: launch.harness,
            cwd,
        })
    }

    /// Opens a conversation for a spawned agent and starts rendering into it.
    ///
    /// The conversation is created up front so the agent has somewhere to
    /// render into from its first message.
    /// Renders a spawned agent into an already-open conversation.
    pub(crate) fn new(
        pending: PendingSession,
        conversation_id: AIConversationId,
        stream_id: ResponseStreamId,
        task_id: crate::ai::agent::task::TaskId,
        controller: warpui::ModelHandle<crate::ai::blocklist::BlocklistAIController>,
        terminal_surface_id: EntityId,
        ctx: &mut ModelContext<Self>,
    ) -> Self {
        let mut model = Self {
            session: pending.session,
            conversation_id,
            stream_id,
            terminal_surface_id,
            controller,
            task_id,
            events: Some(pending.events),
            pending_permission: None,
            turn_open: pending.exchange_open,
            queued_prompts: VecDeque::new(),
            harness: pending.harness,
            cwd: pending.cwd,
        };

        // An agent says nothing until it is asked something, so a conversation
        // opened without this would be blank and give no sign that anything
        // started — which is indistinguishable from nothing having happened.
        model.apply_actions(pending.greeting, ctx);
        model.close_turn(ctx);
        model.pump(ctx);
        model
    }

    /// Sends a prompt to the agent.
    ///
    /// The prompt appears in the conversation as it is sent: the session
    /// renders it before the agent starts answering, so a reader sees the
    /// question above the reply rather than a reply to nothing.
    pub(crate) fn prompt(&mut self, text: String, ctx: &mut ModelContext<Self>) {
        // An agent answers one question at a time. Opening a second exchange
        // now would leave the running turn's output with nowhere to go, and
        // the end of that turn would close the exchange this question was
        // waiting to be answered in.
        if self.turn_open {
            self.queued_prompts.push_back(text);
            return;
        }
        self.start_turn(text, ctx);
    }

    /// Opens an exchange for `text` and sends it to the agent.
    fn start_turn(&mut self, text: String, ctx: &mut ModelContext<Self>) {
        log::info!("acp prompt: {text:?}");
        self.open_turn(Some(text.clone()), ctx);
        if let Err(error) = self.session.send(SessionCommand::Prompt(text)) {
            log::warn!("could not send a prompt to the agent session: {error}");
        }
    }

    /// Starts the next queued question, if the user asked one while the agent
    /// was busy.
    fn start_next_queued_turn(&mut self, ctx: &mut ModelContext<Self>) {
        let Some(text) = self.queued_prompts.pop_front() else {
            return;
        };
        self.start_turn(text, ctx);
    }

    /// Starts an exchange for the turn that is about to run.
    fn open_turn(&mut self, prompt: Option<String>, ctx: &mut ModelContext<Self>) {
        // A fresh stream per turn: reusing one would append this turn's output
        // to the exchange the previous turn already closed.
        self.stream_id = ResponseStreamId::for_acp_session();
        let conversation_id = self.conversation_id;
        // Read the task now for the same reason output does: a conversation
        // restored into a pane renumbers the task this session started with.
        let Some(task_id) = BlocklistAIHistoryModel::as_ref(ctx)
            .conversation(&conversation_id)
            .map(|conversation| conversation.get_root_task_id().clone())
        else {
            log::warn!("no conversation to open a turn in for {conversation_id:?}");
            return;
        };
        let stream_id = self.stream_id.clone();
        self.controller.update(ctx, |controller, ctx| {
            controller.open_acp_exchange(
                conversation_id,
                task_id.clone(),
                stream_id,
                prompt.clone(),
                ctx,
            );
        });
        self.turn_open = true;

        // The exchange shows the question but does not keep it: only a task's
        // messages are written to disk, and a conversation whose root task
        // holds no question is dropped on the next launch for having no
        // initial query. Recording it after the exchange is open puts it in
        // the turn it belongs to.
        if let Some(prompt) = prompt {
            let actions = acp_bridge::user_query(&TaskId(task_id.to_string()), &prompt);
            self.apply_actions(actions, ctx);
        }
    }

    /// Ends the current exchange so the conversation can accept input again.
    fn close_turn(&mut self, ctx: &mut ModelContext<Self>) {
        // Closing an exchange that was never opened is reported as a missing
        // request, which is noise rather than a problem: a session attached to
        // a conversation that already has its messages has no turn to end.
        if !self.turn_open {
            return;
        }
        self.turn_open = false;
        let conversation_id = self.conversation_id;
        let stream_id = self.stream_id.clone();
        self.controller.update(ctx, |controller, ctx| {
            controller.close_acp_exchange(conversation_id, &stream_id, ctx);
        });
    }

    /// Answers the dialog the agent is waiting on.
    ///
    /// Does nothing when no dialog is open: an answer with nothing to apply it
    /// to would be routed to whichever request came next.
    pub(crate) fn answer_permission(&mut self, chosen_index: usize) {
        let Some(question_id) = self.pending_permission.take() else {
            return;
        };
        if let Err(error) = self.session.send(SessionCommand::AnswerPermission {
            question_id,
            chosen_index,
        }) {
            log::warn!("could not answer the agent's permission request: {error}");
        }
    }

    /// The conversation this session renders into.
    pub(crate) fn conversation_id(&self) -> AIConversationId {
        self.conversation_id
    }

    /// Records the session so a later run of Warp can continue it.
    ///
    /// Warp restores the conversation from its own storage on the next launch,
    /// but the agent that produced it is gone by then. Without this the
    /// conversation would come back readable and dead.
    fn remember_session(&self, session_id: String) {
        crate::ai::acp_session_store::remember(
            self.conversation_id,
            crate::ai::acp_session_store::AcpSessionRecord {
                harness: harness_name(self.harness),
                session_id,
                cwd: self.cwd.clone(),
            },
        );
    }

    /// Waits for the next session event, then applies it and waits again.
    ///
    /// The session's channel is drained one event at a time because the model
    /// thread can only be reached from a spawned task's completion. Each
    /// event schedules the next wait, so the loop runs for as long as the
    /// session does.
    fn pump(&mut self, ctx: &mut ModelContext<Self>) {
        let Some(mut events) = self.events.take() else {
            // A wait is already in flight; it will schedule the next one.
            return;
        };

        ctx.spawn(
            async move {
                let event = events.recv().await;
                (events, event)
            },
            move |model, (events, event), ctx| {
                model.events = Some(events);
                match event {
                    Some(event) => {
                        model.apply(event, ctx);
                        model.pump(ctx);
                    }
                    // The sender is gone, which means the session ended
                    // without reporting why. Nothing further will arrive.
                    None => model.events = None,
                }
            },
        );
    }

    /// Applies one session event to the conversation.
    fn apply(&mut self, event: SessionEvent, ctx: &mut ModelContext<Self>) {
        match event {
            // Output arrives a few characters at a time, so logging each one
            // at a level that is on by default buries everything else.
            SessionEvent::Actions(actions) => {
                log::trace!("acp session actions: {actions:?}");
                self.apply_actions(actions, ctx)
            }
            SessionEvent::PermissionRequested {
                question_id,
                actions,
            } => {
                log::info!("acp session asked for permission: {question_id}");
                // Render the dialog first so the user can see what they are
                // being asked before the answer is expected.
                self.apply_actions(actions, ctx);
                self.pending_permission = Some(question_id);
            }
            SessionEvent::Started { session_id } => {
                log::info!("acp session started: {session_id}");
                self.remember_session(session_id);
            }
            SessionEvent::TurnEnded => {
                log::info!("acp session turn ended");
                self.close_turn(ctx);
                self.start_next_queued_turn(ctx);
            }
            SessionEvent::Closed { error } => {
                if let Some(error) = error {
                    log::warn!("the agent session ended in failure: {error}");
                }
                // Nothing will answer what is still waiting, and the exchange
                // the last turn opened would otherwise keep the input blocked.
                self.queued_prompts.clear();
                self.close_turn(ctx);
                self.events = None;
            }
        }
    }

    /// Hands translated actions to the conversation.
    fn apply_actions(
        &mut self,
        actions: Vec<warp_multi_agent_api::ClientAction>,
        ctx: &mut ModelContext<Self>,
    ) {
        let conversation_id = self.conversation_id;
        let stream_id = self.stream_id.clone();
        let terminal_surface_id = self.terminal_surface_id;

        // A conversation renumbers its tasks as it is restored into a pane, so
        // the task this session started with may no longer be the one it has.
        // Asking now, rather than remembering, keeps output going where the
        // conversation currently expects it.
        let Some(task_id) = BlocklistAIHistoryModel::as_ref(ctx)
            .conversation(&conversation_id)
            .map(|conversation| TaskId(conversation.get_root_task_id().to_string()))
        else {
            log::warn!("no conversation to render {conversation_id:?} into");
            return;
        };
        let mut actions = actions;
        for action in &mut actions {
            acp_bridge::retarget_action(action, &task_id);
        }

        let result = BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history.apply_client_actions(
                &stream_id,
                actions,
                conversation_id,
                terminal_surface_id,
                // Nothing translated from ACP carries a skill reference, so
                // there is no path for Warp to resolve. Claiming a local
                // origin would assert a filesystem identity for skills that
                // belong to the agent's own configuration, not Warp's.
                &SkillPathOrigin::Unavailable,
                ctx,
            )
        });

        if let Err(error) = result {
            log::warn!("could not apply agent output to the conversation: {error}");
        }
    }
}

impl Entity for AcpSessionModel {
    type Event = ();
}
