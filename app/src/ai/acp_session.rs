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

use acp_bridge::TaskId;
use acp_bridge::session::{Session, SessionCommand, SessionEvent};
use ai::skills::SkillPathOrigin;
use ai_types::AIConversationId;
use tokio::sync::mpsc::UnboundedReceiver;
use warp_cli::agent::Harness;
use warpui::{Entity, EntityId, ModelContext, SingletonEntity};

use crate::ai::blocklist::ResponseStreamId;
use crate::ai::blocklist::history_model::BlocklistAIHistoryModel;

#[cfg(test)]
#[path = "acp_session_tests.rs"]
mod tests;

/// How a harness is started as an ACP agent.
///
/// Harnesses speak their own protocols natively; an adapter translates one
/// into ACP. Most ship as npm packages, so the adapter is either already on
/// `PATH` or fetched on demand by `npx`.
struct AcpAdapter {
    /// Executable to look for on `PATH`.
    binary: &'static str,
    /// npm package to fall back to when the binary is not installed.
    package: &'static str,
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
        }),
        Harness::Codex => Some(AcpAdapter {
            binary: "codex-acp",
            package: "@agentclientprotocol/codex-acp",
        }),
        // Gemini CLI and OpenCode implement ACP themselves rather than
        // through an adapter, so they are started directly.
        Harness::Gemini => Some(AcpAdapter {
            binary: "gemini",
            package: "@google/gemini-cli",
        }),
        Harness::OpenCode => Some(AcpAdapter {
            binary: "opencode",
            package: "opencode-ai",
        }),
        Harness::Oz | Harness::Unknown => None,
    }
}

/// Builds the command that starts `harness` as an ACP agent.
///
/// Prefers an installed binary so a user who has set one up gets theirs, and
/// falls back to fetching the package with `npx` so the harness works without
/// a separate install step.
pub(crate) fn acp_command_for(harness: Harness) -> Option<String> {
    let adapter = acp_adapter_for(harness)?;

    #[cfg(not(target_family = "wasm"))]
    if let Some(path) = warp_util::path::resolve_executable(adapter.binary) {
        return Some(path.display().to_string());
    }

    Some(format!("npx --yes {}", adapter.package))
}

/// An agent that has been spawned but has no conversation yet.
///
/// Exists so the fallible part of starting a session — spawning the process —
/// can happen outside the model, where a failure can be reported to the user.
pub(crate) struct PendingSession {
    session: Session,
    events: UnboundedReceiver<SessionEvent>,
}

/// One agent session, bound to the conversation it renders into.
pub(crate) struct AcpSessionModel {
    session: Session,
    conversation_id: AIConversationId,
    /// Identifies this session's output to the conversation. Held for the
    /// session's lifetime so every action lands in the same stream.
    stream_id: ResponseStreamId,
    terminal_surface_id: EntityId,
    /// Taken while an event is being awaited and put back afterwards, since
    /// the wait happens off the model thread.
    events: Option<UnboundedReceiver<SessionEvent>>,
    /// The dialog currently waiting on the user, if any. Kept so an answer
    /// can be routed back to the request that raised it.
    pending_permission: Option<String>,
}

impl AcpSessionModel {
    /// Starts `command` as an agent.
    ///
    /// Spawning the agent can fail — the command may not exist — so it happens
    /// before the model is created, letting the caller report the failure
    /// rather than owning a model with no session behind it.
    pub(crate) fn spawn_agent(
        command: &str,
        cwd: std::path::PathBuf,
    ) -> anyhow::Result<PendingSession> {
        let task_id = TaskId(uuid::Uuid::new_v4().to_string());
        let (session, events) = Session::start(command, cwd, task_id)?;
        Ok(PendingSession { session, events })
    }

    /// Opens a conversation for a spawned agent and starts rendering into it.
    ///
    /// The conversation is created up front so the agent has somewhere to
    /// render into from its first message.
    pub(crate) fn new(
        pending: PendingSession,
        terminal_surface_id: EntityId,
        ctx: &mut ModelContext<Self>,
    ) -> Self {
        let conversation_id = BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history.start_new_conversation(
                terminal_surface_id,
                /*is_autoexecute_override*/ false,
                /*is_viewing_shared_session*/ false,
                // The agent is a CLI harness rather than Warp's own, so
                // the conversation is read-only from Warp's side: input
                // goes to the agent, not to Warp's server.
                /*is_cli_agent_transcript*/
                true,
                ctx,
            )
        });

        let mut model = Self {
            session: pending.session,
            conversation_id,
            stream_id: ResponseStreamId::for_acp_session(),
            terminal_surface_id,
            events: Some(pending.events),
            pending_permission: None,
        };
        model.pump(ctx);
        model
    }

    /// Sends a prompt to the agent.
    ///
    /// The prompt appears in the conversation as it is sent: the session
    /// renders it before the agent starts answering, so a reader sees the
    /// question above the reply rather than a reply to nothing.
    pub(crate) fn prompt(&mut self, text: String) {
        if let Err(error) = self.session.send(SessionCommand::Prompt(text)) {
            log::warn!("could not send a prompt to the agent session: {error}");
        }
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
            SessionEvent::Actions(actions) => self.apply_actions(actions, ctx),
            SessionEvent::PermissionRequested {
                question_id,
                actions,
            } => {
                // Render the dialog first so the user can see what they are
                // being asked before the answer is expected.
                self.apply_actions(actions, ctx);
                self.pending_permission = Some(question_id);
            }
            SessionEvent::TurnEnded => {}
            SessionEvent::Closed { error } => {
                if let Some(error) = error {
                    log::warn!("the agent session ended in failure: {error}");
                }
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
