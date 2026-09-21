//! Renders actions as one line each, for tools that watch a session.
//!
//! The generated protobuf types debug-print across dozens of lines, which
//! buries the shape being checked. This says what an action would do to the
//! conversation instead.

use warp_multi_agent_api::message::Message as MessageKind;
use warp_multi_agent_api::message::ToolCall as WarpToolCall;
use warp_multi_agent_api::{ClientAction, client_action};

/// Summarises what an action does to the conversation.
pub fn describe_action(action: &ClientAction) -> String {
    let (verb, message) = match &action.action {
        Some(client_action::Action::AddMessagesToTask(add)) => ("add   ", add.messages.first()),
        Some(client_action::Action::AppendToMessageContent(append)) => {
            ("append", append.message.as_ref())
        }
        Some(client_action::Action::UpdateTaskMessage(update)) => {
            ("update", update.message.as_ref())
        }
        other => return format!("?      {other:?}"),
    };

    let Some(message) = message else {
        return format!("{verb} (no message)");
    };

    let body = match message.message.as_ref() {
        Some(MessageKind::UserQuery(query)) => {
            format!("user_query {:?}", truncate(&query.query))
        }
        Some(MessageKind::AgentOutput(output)) => {
            format!("agent_output {:?}", truncate(&output.text))
        }
        Some(MessageKind::AgentReasoning(reasoning)) => {
            format!("agent_reasoning {:?}", truncate(&reasoning.reasoning))
        }
        Some(MessageKind::ToolCall(call)) => describe_tool_call(call),
        Some(MessageKind::ToolCallResult(result)) => {
            format!("tool_call_result {}", result.tool_call_id)
        }
        other => format!("{other:?}"),
    };

    format!("{verb} {body}")
}

/// Names the tool a call carries, and its arguments or choices.
fn describe_tool_call(call: &WarpToolCall) -> String {
    use warp_multi_agent_api::message::tool_call::Tool;

    match &call.tool {
        Some(Tool::CallMcpTool(mcp)) => {
            let arg_names = mcp
                .args
                .as_ref()
                .map(|args| args.fields.keys().cloned().collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            format!("tool_call {:?} args[{arg_names}]", mcp.name)
        }
        Some(Tool::AskUserQuestion(ask)) => {
            let question = ask
                .questions
                .first()
                .map(|question| question.question.as_str())
                .unwrap_or("");
            format!("ask_user_question {question:?}")
        }
        other => format!("tool_call {other:?}"),
    }
}

/// Shortens streamed text so one chunk stays on one line.
fn truncate(text: &str) -> String {
    const LIMIT: usize = 48;
    let cleaned = text.replace('\n', "\\n");
    match cleaned.char_indices().nth(LIMIT) {
        Some((byte, _)) => format!("{}…", &cleaned[..byte]),
        None => cleaned,
    }
}
