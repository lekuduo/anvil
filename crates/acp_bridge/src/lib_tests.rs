use agent_client_protocol::schema::v1::{
    Content, ContentChunk, SessionUpdate, ToolCallUpdateFields, ToolKind,
};

use super::*;

/// Builds a translator whose message ids are predictable, so assertions can
/// name them directly.
fn translator() -> Translator {
    let mut counter = 0;
    Translator::with_id_generator(
        TaskId("task-1".to_owned()),
        Box::new(move || {
            counter += 1;
            format!("msg-{counter}")
        }),
    )
}

fn agent_chunk(text: &str) -> SessionUpdate {
    SessionUpdate::AgentMessageChunk(ContentChunk::new(text.into()))
}

fn thought_chunk(text: &str) -> SessionUpdate {
    SessionUpdate::AgentThoughtChunk(ContentChunk::new(text.into()))
}

/// Extracts the action variant name, for asserting on shape without matching
/// every field.
fn action_kind(action: &ClientAction) -> &'static str {
    match &action.action {
        Some(client_action::Action::AddMessagesToTask(_)) => "add",
        Some(client_action::Action::AppendToMessageContent(_)) => "append",
        _ => "other",
    }
}

/// Pulls the text out of whichever message kind an action carries.
fn action_text(action: &ClientAction) -> String {
    let message = match &action.action {
        Some(client_action::Action::AddMessagesToTask(add)) => {
            add.messages.first().expect("action carries no message")
        }
        Some(client_action::Action::AppendToMessageContent(append)) => {
            append.message.as_ref().expect("action carries no message")
        }
        _ => panic!("action carries no message"),
    };
    match message.message.as_ref().expect("message has no content") {
        MessageKind::AgentOutput(output) => output.text.clone(),
        MessageKind::AgentReasoning(reasoning) => reasoning.reasoning.clone(),
        other => panic!("unexpected message kind: {other:?}"),
    }
}

#[test]
fn first_chunk_opens_a_message_and_later_chunks_extend_it() {
    let mut translator = translator();

    let opening = translator.translate(&agent_chunk("Hello"));
    let continuing = translator.translate(&agent_chunk(", world"));

    // Warp needs the message created before anything can be appended to it,
    // so the first chunk must not be an append.
    assert_eq!(action_kind(&opening[0]), "add");
    assert_eq!(action_kind(&continuing[0]), "append");
    assert_eq!(action_text(&opening[0]), "Hello");
    assert_eq!(action_text(&continuing[0]), ", world");
}

#[test]
fn appends_target_the_message_the_stream_opened() {
    let mut translator = translator();

    translator.translate(&agent_chunk("first"));
    let continuing = translator.translate(&agent_chunk("second"));

    let Some(client_action::Action::AppendToMessageContent(append)) = &continuing[0].action else {
        panic!("expected an append action");
    };
    assert_eq!(
        append
            .message
            .as_ref()
            .expect("append carries a message")
            .id,
        "msg-1"
    );
}

#[test]
fn prose_and_reasoning_accumulate_into_separate_messages() {
    let mut translator = translator();

    // Some harnesses interleave reasoning with prose. Each belongs in its own
    // UI block, so neither may continue the other's message.
    let prose = translator.translate(&agent_chunk("answer"));
    let thought = translator.translate(&thought_chunk("thinking"));
    let more_prose = translator.translate(&agent_chunk(" continues"));

    assert_eq!(action_kind(&prose[0]), "add");
    assert_eq!(action_kind(&thought[0]), "add");
    assert_eq!(action_kind(&more_prose[0]), "append");
    assert_eq!(action_text(&more_prose[0]), " continues");
}

#[test]
fn reasoning_becomes_a_reasoning_message_not_prose() {
    let mut translator = translator();

    let actions = translator.translate(&thought_chunk("deliberating"));

    let Some(client_action::Action::AddMessagesToTask(add)) = &actions[0].action else {
        panic!("expected an add action");
    };
    let message = add.messages.first().expect("action carries a message");
    assert!(matches!(
        message.message,
        Some(MessageKind::AgentReasoning(_))
    ));
}

#[test]
fn append_masks_name_the_field_matching_the_message_kind() {
    let mut translator = translator();

    translator.translate(&agent_chunk("a"));
    let prose = translator.translate(&agent_chunk("b"));
    translator.translate(&thought_chunk("x"));
    let reasoning = translator.translate(&thought_chunk("y"));

    // A mask naming the wrong field would silently append to a string the
    // message does not have.
    let mask_paths = |action: &ClientAction| match &action.action {
        Some(client_action::Action::AppendToMessageContent(append)) => append
            .mask
            .as_ref()
            .expect("append carries a mask")
            .paths
            .clone(),
        _ => panic!("expected an append action"),
    };
    assert_eq!(mask_paths(&prose[0]), ["agent_output.text"]);
    assert_eq!(mask_paths(&reasoning[0]), ["agent_reasoning.reasoning"]);
}

#[test]
fn ending_a_turn_starts_the_next_one_in_a_fresh_message() {
    let mut translator = translator();

    translator.translate(&agent_chunk("turn one"));
    translator.end_turn();
    let next_turn = translator.translate(&agent_chunk("turn two"));

    // Without this, a new turn's output would land inside the previous
    // turn's block.
    assert_eq!(action_kind(&next_turn[0]), "add");
}

#[test]
fn empty_chunks_produce_no_action() {
    let mut translator = translator();

    let actions = translator.translate(&agent_chunk(""));

    // An empty chunk would otherwise open a message with nothing in it.
    assert!(actions.is_empty());
    // And it must not count as opening the stream, or the next real chunk
    // would try to append to a message that was never created.
    assert_eq!(
        action_kind(&translator.translate(&agent_chunk("real"))[0]),
        "add"
    );
}

#[test]
fn unmapped_updates_are_dropped_rather_than_failing() {
    let mut translator = translator();

    // Agents send surfaces this build has no UI for. Dropping them keeps the
    // session alive; the alternative is refusing to render anything at all.
    let actions = translator.translate(&SessionUpdate::UserMessageChunk(ContentChunk::new(
        "typed by the user".into(),
    )));

    assert!(actions.is_empty());
}

#[test]
fn messages_carry_the_task_they_belong_to() {
    let mut translator = translator();

    let actions = translator.translate(&agent_chunk("hello"));

    let Some(client_action::Action::AddMessagesToTask(add)) = &actions[0].action else {
        panic!("expected an add action");
    };
    assert_eq!(add.task_id, "task-1");
    assert_eq!(
        add.messages
            .first()
            .expect("action carries a message")
            .task_id,
        "task-1"
    );
}

fn tool_call(id: &'static str, title: &str) -> ToolCall {
    ToolCall::new(id, title).kind(ToolKind::Execute)
}

fn finished(id: &'static str, status: ToolCallStatus, text: &str) -> SessionUpdate {
    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        id,
        ToolCallUpdateFields::new()
            .status(status)
            .content(vec![ToolCallContent::Content(Content::new(text))]),
    ))
}

/// Pulls the tool call out of an add action, for asserting on its shape.
fn added_tool_call(action: &ClientAction) -> WarpToolCall {
    let Some(client_action::Action::AddMessagesToTask(add)) = &action.action else {
        panic!("expected an add action");
    };
    match add
        .messages
        .first()
        .expect("action carries a message")
        .message
        .as_ref()
    {
        Some(MessageKind::ToolCall(call)) => call.clone(),
        other => panic!("expected a tool call message, got {other:?}"),
    }
}

/// Pulls the tool call result out of an add action.
fn added_tool_result(action: &ClientAction) -> WarpToolCallResult {
    let Some(client_action::Action::AddMessagesToTask(add)) = &action.action else {
        panic!("expected an add action");
    };
    match add
        .messages
        .first()
        .expect("action carries a message")
        .message
        .as_ref()
    {
        Some(MessageKind::ToolCallResult(result)) => result.clone(),
        other => panic!("expected a tool call result message, got {other:?}"),
    }
}

#[test]
fn tool_calls_become_generic_mcp_calls() {
    let mut translator = translator();

    let actions = translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Terminal")));

    // Warp's tool vocabulary is a closed set; ACP's is open. Claiming an
    // execute-kind call is specifically a RunShellCommand would assert fields
    // ACP never promised.
    let call = added_tool_call(&actions[0]);
    assert_eq!(call.tool_call_id, "call-1");
    assert!(matches!(call.tool, Some(tool_call::Tool::CallMcpTool(_))));
}

#[test]
fn a_programmatic_name_is_preferred_over_the_human_title() {
    let mut translator = translator();

    let actions = translator.translate(&SessionUpdate::ToolCall(
        tool_call("call-1", "Run a shell command").name(Some("bash".to_owned())),
    ));

    let Some(tool_call::Tool::CallMcpTool(mcp)) = added_tool_call(&actions[0]).tool else {
        panic!("expected an MCP tool call");
    };
    assert_eq!(mcp.name, "bash");
}

#[test]
fn the_title_names_the_call_when_the_agent_supplies_no_name() {
    let mut translator = translator();

    let actions = translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Read File")));

    let Some(tool_call::Tool::CallMcpTool(mcp)) = added_tool_call(&actions[0]).tool else {
        panic!("expected an MCP tool call");
    };
    assert_eq!(mcp.name, "Read File");
}

#[test]
fn tool_input_is_carried_across_as_named_arguments() {
    let mut translator = translator();

    let actions = translator.translate(&SessionUpdate::ToolCall(
        tool_call("call-1", "Terminal").raw_input(Some(serde_json::json!({
            "command": "ls",
            "timeout": 30,
            "quiet": true,
        }))),
    ));

    let Some(tool_call::Tool::CallMcpTool(mcp)) = added_tool_call(&actions[0]).tool else {
        panic!("expected an MCP tool call");
    };
    let args = mcp.args.expect("call carries arguments");
    assert_eq!(args.fields.len(), 3);
    assert!(matches!(
        args.fields["command"].kind,
        Some(prost_types::value::Kind::StringValue(ref text)) if text == "ls"
    ));
    assert!(matches!(
        args.fields["quiet"].kind,
        Some(prost_types::value::Kind::BoolValue(true))
    ));
}

#[test]
fn input_that_is_not_an_object_is_dropped_rather_than_reshaped() {
    let mut translator = translator();

    // Warp's arguments are named fields. A bare string has no field name to
    // live under, and inventing one would misrepresent the call.
    let actions = translator.translate(&SessionUpdate::ToolCall(
        tool_call("call-1", "Terminal").raw_input(Some(serde_json::json!("just a string"))),
    ));

    let Some(tool_call::Tool::CallMcpTool(mcp)) = added_tool_call(&actions[0]).tool else {
        panic!("expected an MCP tool call");
    };
    assert!(mcp.args.is_none());
}

#[test]
fn completion_produces_a_result_carrying_the_output() {
    let mut translator = translator();

    translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Terminal")));
    let actions = translator.translate(&finished("call-1", ToolCallStatus::Completed, "file.txt"));

    let result = added_tool_result(&actions[0]);
    assert_eq!(result.tool_call_id, "call-1");
    let Some(tool_call_result::Result::CallMcpTool(mcp)) = result.result else {
        panic!("expected an MCP tool result");
    };
    let Some(call_mcp_tool_result::Result::Success(success)) = mcp.result else {
        panic!("expected a successful result");
    };
    assert!(matches!(
        success.results[0].result,
        Some(success::result::Result::Text(ref text)) if text.text == "file.txt"
    ));
}

#[test]
fn failure_produces_an_error_result_not_a_successful_one() {
    let mut translator = translator();

    translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Terminal")));
    let actions = translator.translate(&finished(
        "call-1",
        ToolCallStatus::Failed,
        "command not found",
    ));

    let Some(tool_call_result::Result::CallMcpTool(mcp)) = added_tool_result(&actions[0]).result
    else {
        panic!("expected an MCP tool result");
    };
    assert!(matches!(
        mcp.result,
        Some(call_mcp_tool_result::Result::Error(ref error)) if error.message == "command not found"
    ));
}

#[test]
fn progress_updates_render_nothing_until_the_call_finishes() {
    let mut translator = translator();

    translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Terminal")));
    let running = translator.translate(&finished("call-1", ToolCallStatus::InProgress, "working"));
    let pending = translator.translate(&finished("call-1", ToolCallStatus::Pending, ""));

    // A call still running has no outcome to show, and emitting one would put
    // a premature result block in the transcript.
    assert!(running.is_empty());
    assert!(pending.is_empty());
}

#[test]
fn a_result_for_an_unannounced_call_is_dropped() {
    let mut translator = translator();

    // Without a preceding tool_call there is no block for the result to
    // belong to, so rendering it would produce an orphaned outcome.
    let actions = translator.translate(&finished("never-seen", ToolCallStatus::Completed, "out"));

    assert!(actions.is_empty());
}

#[test]
fn a_tool_call_closes_open_prose_so_later_text_lands_below_it() {
    let mut translator = translator();

    translator.translate(&agent_chunk("Let me check"));
    translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Terminal")));
    let after = translator.translate(&agent_chunk("Found it"));

    // Appending to the message opened before the call would place this text
    // above the tool block rather than after it.
    assert_eq!(action_kind(&after[0]), "add");
}
