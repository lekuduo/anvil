//! Translates Agent Client Protocol session updates into Warp conversation actions.
//!
//! Warp renders a conversation by applying [`ClientAction`]s to a task tree.
//! Its own agent produces those actions server-side; an ACP agent produces
//! [`SessionUpdate`] notifications instead. This crate is the adapter between
//! the two, so any harness that speaks ACP — Claude Code, Codex, opencode —
//! drives the same native UI as Warp's own agent.
//!
//! The translation is pure: updates in, actions out, no I/O. That keeps the
//! protocol mapping testable on its own, without a running terminal or a live
//! agent.
//!
//! # Why this needs state
//!
//! The two protocols disagree about how streaming works. ACP streams content
//! as chunks tagged with a message id, leaving the client to accumulate them.
//! Warp expects a message to be created once with [`AddMessagesToTask`], then
//! extended with [`AppendToMessageContent`]. A [`Translator`] remembers which
//! ACP messages it has already opened so it can pick the right action.

use std::collections::HashMap;

use agent_client_protocol::schema::v1::{ContentBlock, SessionUpdate};
use warp_multi_agent_api::client_action::{AddMessagesToTask, AppendToMessageContent};
use warp_multi_agent_api::message::{AgentOutput, AgentReasoning, Message as MessageKind};
use warp_multi_agent_api::{ClientAction, Message, client_action};

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

/// Identifies the Warp task that translated messages are appended to.
///
/// ACP has no notion of tasks — a session is a flat sequence of updates — so
/// the caller decides which task a session's output belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskId(pub String);

/// Tracks the streaming state of one ACP session.
///
/// A translator belongs to a single session and a single task. Reuse across
/// sessions would conflate message ids that are only unique within a session.
pub struct Translator {
    task_id: TaskId,
    /// Warp message ids for ACP content already opened, keyed by the stream it
    /// belongs to. ACP v1 chunks carry no message id of their own, so
    /// consecutive chunks of the same kind accumulate into one Warp message
    /// until something else interrupts them.
    open_messages: HashMap<Stream, String>,
    /// Generates Warp message ids. Held as a field so tests can make the
    /// output deterministic.
    next_id: Box<dyn FnMut() -> String + Send>,
}

/// The kinds of content that accumulate into their own message.
///
/// Agent prose and agent reasoning stream concurrently in some harnesses, and
/// each belongs in its own UI block, so they cannot share an open message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Stream {
    AgentMessage,
    AgentThought,
}

impl Translator {
    /// Creates a translator that appends to `task_id`, generating message ids
    /// with UUIDs.
    pub fn new(task_id: TaskId) -> Self {
        Self::with_id_generator(task_id, Box::new(|| uuid::Uuid::new_v4().to_string()))
    }

    /// Creates a translator with a caller-supplied id generator.
    ///
    /// Tests use this to assert on exact output; production uses [`new`].
    ///
    /// [`new`]: Self::new
    pub fn with_id_generator(task_id: TaskId, next_id: Box<dyn FnMut() -> String + Send>) -> Self {
        Self {
            task_id,
            open_messages: HashMap::new(),
            next_id,
        }
    }

    /// Translates one session update into the actions that render it.
    ///
    /// Returns an empty vector for updates Anvil does not render yet, rather
    /// than failing: an agent is free to send surfaces this build has no UI
    /// for, and dropping them is preferable to breaking the session.
    pub fn translate(&mut self, update: &SessionUpdate) -> Vec<ClientAction> {
        match update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                self.stream_text(Stream::AgentMessage, &chunk.content)
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                self.stream_text(Stream::AgentThought, &chunk.content)
            }
            _ => Vec::new(),
        }
    }

    /// Emits the action that adds `content` to the given stream.
    ///
    /// The first chunk of a stream opens a message; later chunks append to it.
    /// Non-text content is skipped — images and resources need their own
    /// message kinds, which this build does not map yet.
    fn stream_text(&mut self, stream: Stream, content: &ContentBlock) -> Vec<ClientAction> {
        let ContentBlock::Text(text) = content else {
            return Vec::new();
        };

        // An empty chunk would open a message with nothing in it, leaving an
        // empty block in the transcript.
        if text.text.is_empty() {
            return Vec::new();
        }

        match self.open_messages.get(&stream) {
            Some(message_id) => {
                vec![append_action(
                    &self.task_id,
                    message_id.clone(),
                    stream,
                    &text.text,
                )]
            }
            None => {
                let message_id = (self.next_id)();
                self.open_messages.insert(stream, message_id.clone());
                vec![add_action(&self.task_id, message_id, stream, &text.text)]
            }
        }
    }

    /// Closes every open message so the next chunk starts a fresh one.
    ///
    /// Call this when a prompt turn ends. Without it, output from the next
    /// turn would be appended to the previous turn's block.
    pub fn end_turn(&mut self) {
        self.open_messages.clear();
    }
}

impl std::fmt::Debug for Translator {
    /// Renders everything except the id generator, which is a closure and has
    /// no useful representation.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Translator")
            .field("task_id", &self.task_id)
            .field("open_messages", &self.open_messages)
            .finish_non_exhaustive()
    }
}

/// Builds the Warp message that carries `text` for `stream`.
fn message_for(task_id: &TaskId, message_id: String, stream: Stream, text: &str) -> Message {
    let kind = match stream {
        Stream::AgentMessage => MessageKind::AgentOutput(AgentOutput {
            text: text.to_owned(),
        }),
        Stream::AgentThought => MessageKind::AgentReasoning(AgentReasoning {
            reasoning: text.to_owned(),
            // ACP reports reasoning as it streams and never says how long it
            // took, so the duration stays unset. Warp treats an unset duration
            // as "still reasoning".
            finished_duration: None,
        }),
    };

    Message {
        id: message_id,
        task_id: task_id.0.clone(),
        message: Some(kind),
        ..Default::default()
    }
}

/// The message field that `stream`'s text lives in.
///
/// Append actions carry a field mask naming which string to extend, so the
/// mask has to match the message kind.
fn content_field(stream: Stream) -> &'static str {
    match stream {
        Stream::AgentMessage => "agent_output.text",
        Stream::AgentThought => "agent_reasoning.reasoning",
    }
}

/// Wraps a message in the action that creates it.
fn add_action(task_id: &TaskId, message_id: String, stream: Stream, text: &str) -> ClientAction {
    ClientAction {
        action: Some(client_action::Action::AddMessagesToTask(
            AddMessagesToTask {
                task_id: task_id.0.clone(),
                messages: vec![message_for(task_id, message_id, stream, text)],
            },
        )),
    }
}

/// Wraps a message in the action that extends an existing one.
fn append_action(task_id: &TaskId, message_id: String, stream: Stream, text: &str) -> ClientAction {
    ClientAction {
        action: Some(client_action::Action::AppendToMessageContent(
            AppendToMessageContent {
                task_id: task_id.0.clone(),
                message: Some(message_for(task_id, message_id, stream, text)),
                mask: Some(prost_types::FieldMask {
                    paths: vec![content_field(stream).to_owned()],
                }),
            },
        )),
    }
}
