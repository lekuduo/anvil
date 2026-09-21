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

use agent_client_protocol::schema::v1::{
    ContentBlock, SessionUpdate, ToolCall, ToolCallContent, ToolCallStatus, ToolCallUpdate,
};
use warp_multi_agent_api::call_mcp_tool_result::success;
use warp_multi_agent_api::client_action::{AddMessagesToTask, AppendToMessageContent};
use warp_multi_agent_api::message::tool_call::CallMcpTool;
use warp_multi_agent_api::message::tool_call_result;
use warp_multi_agent_api::message::{
    AgentOutput, AgentReasoning, Message as MessageKind, ToolCall as WarpToolCall,
    ToolCallResult as WarpToolCallResult, tool_call,
};
use warp_multi_agent_api::{
    CallMcpToolResult, ClientAction, Message, call_mcp_tool_result, client_action,
};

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
    /// Warp message ids for tool calls that have been announced, keyed by ACP
    /// tool call id. A result update names only the call it belongs to, so the
    /// translator has to remember which calls it has already rendered.
    tool_messages: HashMap<String, String>,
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
            tool_messages: HashMap::new(),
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
            SessionUpdate::ToolCall(call) => self.open_tool_call(call),
            SessionUpdate::ToolCallUpdate(update) => self.update_tool_call(update),
            _ => Vec::new(),
        }
    }

    /// Renders a newly announced tool call.
    ///
    /// Warp's tool vocabulary is a closed set of specific tools, while ACP's is
    /// open: a title, a kind, and free-form input. Every ACP call therefore
    /// becomes a `CallMCPTool`, the one Warp variant that carries an arbitrary
    /// name and JSON arguments. Mapping kinds onto Warp's specific variants
    /// instead would claim more than ACP guarantees — an `execute` call is not
    /// necessarily a shell command with the fields `RunShellCommand` expects.
    ///
    /// A tool call interrupts prose, so any open message is closed first.
    /// Otherwise text arriving after the call would be appended above it.
    fn open_tool_call(&mut self, call: &ToolCall) -> Vec<ClientAction> {
        self.open_messages.clear();

        let message_id = (self.next_id)();
        self.tool_messages
            .insert(call.tool_call_id.to_string(), message_id.clone());

        let message = Message {
            id: message_id,
            task_id: self.task_id.0.clone(),
            message: Some(MessageKind::ToolCall(WarpToolCall {
                tool_call_id: call.tool_call_id.to_string(),
                tool: Some(tool_call::Tool::CallMcpTool(CallMcpTool {
                    // ACP's `name` is the programmatic identifier when the
                    // agent supplies one; `title` is always present but is
                    // written for people.
                    name: call.name.clone().unwrap_or_else(|| call.title.clone()),
                    args: json_to_struct(call.raw_input.as_ref()),
                    ..Default::default()
                })),
            })),
            ..Default::default()
        };

        vec![ClientAction {
            action: Some(client_action::Action::AddMessagesToTask(
                AddMessagesToTask {
                    task_id: self.task_id.0.clone(),
                    messages: vec![message],
                },
            )),
        }]
    }

    /// Renders the outcome of a tool call once it finishes.
    ///
    /// ACP reports progress through the same update type it uses for
    /// completion, distinguished by status. Only terminal states produce a
    /// result message; `Pending` and `InProgress` describe a call that is
    /// still running and have nothing to show yet.
    fn update_tool_call(&mut self, update: &ToolCallUpdate) -> Vec<ClientAction> {
        let Some(status) = update.fields.status else {
            return Vec::new();
        };
        if !matches!(status, ToolCallStatus::Completed | ToolCallStatus::Failed) {
            return Vec::new();
        }

        // A result for a call we never saw announced has nothing to attach to.
        let tool_call_id = update.tool_call_id.to_string();
        if !self.tool_messages.contains_key(&tool_call_id) {
            return Vec::new();
        }

        let text = update
            .fields
            .content
            .as_ref()
            .map(|content| tool_content_text(content))
            .unwrap_or_default();

        let result = match status {
            ToolCallStatus::Failed => {
                call_mcp_tool_result::Result::Error(call_mcp_tool_result::Error { message: text })
            }
            _ => call_mcp_tool_result::Result::Success(call_mcp_tool_result::Success {
                results: vec![success::Result {
                    result: Some(success::result::Result::Text(success::result::Text {
                        text,
                    })),
                }],
            }),
        };

        let message = Message {
            id: (self.next_id)(),
            task_id: self.task_id.0.clone(),
            message: Some(MessageKind::ToolCallResult(WarpToolCallResult {
                tool_call_id,
                result: Some(tool_call_result::Result::CallMcpTool(CallMcpToolResult {
                    result: Some(result),
                })),
                ..Default::default()
            })),
            ..Default::default()
        };

        vec![ClientAction {
            action: Some(client_action::Action::AddMessagesToTask(
                AddMessagesToTask {
                    task_id: self.task_id.0.clone(),
                    messages: vec![message],
                },
            )),
        }]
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
    ///
    /// Tool calls are forgotten too: a result arriving after the turn that
    /// requested it has no block left to attach to.
    pub fn end_turn(&mut self) {
        self.open_messages.clear();
        self.tool_messages.clear();
    }
}

impl std::fmt::Debug for Translator {
    /// Renders everything except the id generator, which is a closure and has
    /// no useful representation.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Translator")
            .field("task_id", &self.task_id)
            .field("open_messages", &self.open_messages)
            .field("tool_messages", &self.tool_messages)
            .finish_non_exhaustive()
    }
}

/// Converts ACP's free-form tool input into the named arguments Warp expects.
///
/// `CallMCPTool` carries a protobuf `Struct`, which models a JSON object.
/// Input that is not an object — a bare string or array — has no place to go,
/// so it is dropped rather than forced into a shape it does not have.
fn json_to_struct(value: Option<&serde_json::Value>) -> Option<prost_types::Struct> {
    let object = value?.as_object()?;
    let fields = object
        .iter()
        .map(|(key, value)| (key.clone(), json_to_prost(value)))
        .collect();
    Some(prost_types::Struct { fields })
}

/// Converts one JSON value into its protobuf equivalent.
fn json_to_prost(value: &serde_json::Value) -> prost_types::Value {
    use prost_types::value::Kind;

    let kind = match value {
        serde_json::Value::Null => Kind::NullValue(0),
        serde_json::Value::Bool(flag) => Kind::BoolValue(*flag),
        // Protobuf's Value models every number as a double. Integers beyond
        // 2^53 lose precision, which is why the conversion is fallible; such a
        // number is kept as text rather than silently rounded.
        serde_json::Value::Number(number) => match number.as_f64() {
            Some(float) => Kind::NumberValue(float),
            None => Kind::StringValue(number.to_string()),
        },
        serde_json::Value::String(text) => Kind::StringValue(text.clone()),
        serde_json::Value::Array(items) => Kind::ListValue(prost_types::ListValue {
            values: items.iter().map(json_to_prost).collect(),
        }),
        serde_json::Value::Object(object) => Kind::StructValue(prost_types::Struct {
            fields: object
                .iter()
                .map(|(key, value)| (key.clone(), json_to_prost(value)))
                .collect(),
        }),
    };
    prost_types::Value { kind: Some(kind) }
}

/// Flattens a tool call's reported content into displayable text.
///
/// ACP content comes in three shapes. Plain content and terminal output are
/// already text. A diff is not, and rendering it as a diff view needs a Warp
/// message kind this build does not map yet, so it is summarised by the file
/// it touches rather than dropped entirely.
fn tool_content_text(content: &[ToolCallContent]) -> String {
    content
        .iter()
        .filter_map(|item| match item {
            ToolCallContent::Content(inner) => match &inner.content {
                ContentBlock::Text(text) => Some(text.text.clone()),
                _ => None,
            },
            ToolCallContent::Diff(diff) => Some(format!("(diff: {})", diff.path.display())),
            ToolCallContent::Terminal(terminal) => {
                Some(format!("(terminal: {})", terminal.terminal_id))
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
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
