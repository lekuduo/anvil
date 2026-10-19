use agent_client_protocol::schema::v1::{
    Content, ContentChunk, PermissionOption, SessionUpdate, ToolCallUpdateFields, ToolKind,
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
fn a_call_announced_before_its_arguments_still_carries_an_argument_set() {
    let mut translator = translator();

    // An agent announces a call and streams its arguments afterwards, so
    // `raw_input` is absent here. Warp rejects a call whose arguments are
    // missing outright, and that rejection leaves the task unable to accept
    // anything further — the conversation stops rendering mid-answer.
    let actions = translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Terminal")));

    let Some(tool_call::Tool::CallMcpTool(mcp)) = added_tool_call(&actions[0]).tool else {
        panic!("expected an MCP tool call");
    };
    let args = mcp.args.expect("an announced call must carry an argument set");
    assert!(args.fields.is_empty());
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
    // live under, and inventing one would misrepresent the call. Dropping it
    // leaves the call with nothing to show, which is still an argument set:
    // omitting the set entirely is what Warp rejects.
    let actions = translator.translate(&SessionUpdate::ToolCall(
        tool_call("call-1", "Terminal").raw_input(Some(serde_json::json!("just a string"))),
    ));

    let Some(tool_call::Tool::CallMcpTool(mcp)) = added_tool_call(&actions[0]).tool else {
        panic!("expected an MCP tool call");
    };
    assert!(mcp.args.is_some_and(|args| args.fields.is_empty()));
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

fn permission_request(title: &str) -> RequestPermissionRequest {
    RequestPermissionRequest::new(
        "session-1",
        ToolCallUpdate::new(
            "call-1",
            ToolCallUpdateFields::new().title(title.to_owned()),
        ),
        vec![
            PermissionOption::new(
                "allow-always",
                "Yes, allow all edits",
                PermissionOptionKind::AllowAlways,
            ),
            PermissionOption::new("allow-once", "Yes", PermissionOptionKind::AllowOnce),
            PermissionOption::new("reject", "No", PermissionOptionKind::RejectOnce),
        ],
    )
}

/// Pulls the multiple choice out of a rendered permission dialog.
fn asked_question(action: &ClientAction) -> ask_user_question::Question {
    let Some(tool_call::Tool::AskUserQuestion(ask)) = added_tool_call(action).tool else {
        panic!("expected an ask-user-question tool call");
    };
    ask.questions
        .into_iter()
        .next()
        .expect("dialog has a question")
}

fn choices(question: &ask_user_question::Question) -> ask_user_question::MultipleChoice {
    let Some(ask_user_question::question::QuestionType::MultipleChoice(choice)) =
        question.question_type.clone()
    else {
        panic!("expected a multiple choice question");
    };
    choice
}

#[test]
fn a_permission_request_becomes_a_dialog_listing_the_agents_options() {
    let mut translator = translator();

    let actions = translator.request_permission(&permission_request("edit main.rs"));

    // The options are the agent's to define; presenting anything else would
    // offer the user a choice the agent cannot honour.
    let choice = choices(&asked_question(&actions[0]));
    let labels: Vec<_> = choice.options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(labels, ["Yes, allow all edits", "Yes", "No"]);
    assert!(!choice.is_multiselect);
    assert!(!choice.supports_other);
}

#[test]
fn the_dialog_names_what_is_being_approved() {
    let mut translator = translator();

    let actions = translator.request_permission(&permission_request("edit main.rs"));

    assert_eq!(asked_question(&actions[0]).question, "Allow edit main.rs?");
}

#[test]
fn a_request_without_a_title_still_asks_an_answerable_question() {
    let mut translator = translator();

    let request = RequestPermissionRequest::new(
        "session-1",
        ToolCallUpdate::new("call-1", ToolCallUpdateFields::new()),
        vec![PermissionOption::new(
            "ok",
            "Yes",
            PermissionOptionKind::AllowOnce,
        )],
    );
    let actions = translator.request_permission(&request);

    // A blank prompt would leave the user guessing what they are approving.
    assert_eq!(asked_question(&actions[0]).question, "Allow this action?");
}

#[test]
fn granting_once_is_recommended_over_granting_always() {
    let mut translator = translator();

    let actions = translator.request_permission(&permission_request("edit main.rs"));

    // Allow-always is listed first here, so highlighting by position would
    // nudge the user into blanket approval.
    assert_eq!(
        choices(&asked_question(&actions[0])).recommended_option_index,
        1
    );
}

#[test]
fn the_first_option_is_recommended_when_none_grants_a_single_use() {
    let mut translator = translator();

    let request = RequestPermissionRequest::new(
        "session-1",
        ToolCallUpdate::new(
            "call-1",
            ToolCallUpdateFields::new().title("run".to_owned()),
        ),
        vec![
            PermissionOption::new("always", "Always", PermissionOptionKind::AllowAlways),
            PermissionOption::new("never", "Never", PermissionOptionKind::RejectAlways),
        ],
    );
    let actions = translator.request_permission(&request);

    assert_eq!(
        choices(&asked_question(&actions[0])).recommended_option_index,
        0
    );
}

#[test]
fn a_request_with_no_options_renders_nothing() {
    let mut translator = translator();

    let request = RequestPermissionRequest::new(
        "session-1",
        ToolCallUpdate::new(
            "call-1",
            ToolCallUpdateFields::new().title("run".to_owned()),
        ),
        Vec::new(),
    );

    // A dialog with no choices cannot be answered, and showing one would
    // strand the turn waiting on an impossible decision.
    assert!(translator.request_permission(&request).is_empty());
}

#[test]
fn the_users_choice_selects_the_option_id_the_agent_offered() {
    let mut translator = translator();

    translator.request_permission(&permission_request("edit main.rs"));
    let response = translator.permission_response("permission-call-1", 1);

    // Warp reports a position; ACP expects the id that sat at it.
    let RequestPermissionOutcome::Selected(selected) = response.outcome else {
        panic!("expected a selected outcome");
    };
    assert_eq!(selected.option_id.to_string(), "allow-once");
}

#[test]
fn an_out_of_range_choice_cancels_rather_than_guessing() {
    let mut translator = translator();

    translator.request_permission(&permission_request("edit main.rs"));
    let response = translator.permission_response("permission-call-1", 99);

    // Falling back to any option would grant a permission the user never
    // chose.
    assert!(matches!(
        response.outcome,
        RequestPermissionOutcome::Cancelled
    ));
}

#[test]
fn answering_a_question_that_was_never_asked_cancels() {
    let mut translator = translator();

    let response = translator.permission_response("never-asked", 0);

    assert!(matches!(
        response.outcome,
        RequestPermissionOutcome::Cancelled
    ));
}

#[test]
fn a_dialog_can_only_be_answered_once() {
    let mut translator = translator();

    translator.request_permission(&permission_request("edit main.rs"));
    translator.permission_response("permission-call-1", 1);
    let repeated = translator.permission_response("permission-call-1", 1);

    // A second answer would grant permission the agent is no longer waiting
    // on, for a decision the user already made.
    assert!(matches!(
        repeated.outcome,
        RequestPermissionOutcome::Cancelled
    ));
}

#[test]
fn ending_a_turn_abandons_an_unanswered_dialog() {
    let mut translator = translator();

    translator.request_permission(&permission_request("edit main.rs"));
    translator.end_turn();
    let response = translator.permission_response("permission-call-1", 1);

    assert!(matches!(
        response.outcome,
        RequestPermissionOutcome::Cancelled
    ));
}

#[test]
fn a_permission_dialog_closes_open_prose() {
    let mut translator = translator();

    translator.translate(&agent_chunk("I need to edit this"));
    translator.request_permission(&permission_request("edit main.rs"));
    let after = translator.translate(&agent_chunk("Thanks"));

    assert_eq!(action_kind(&after[0]), "add");
}

#[test]
fn arguments_arriving_after_the_announcement_are_filled_in() {
    let mut translator = translator();

    // Both Claude Code and Codex announce a call with an empty input object
    // and send the real arguments on a later update, because the model is
    // still writing them when the call is announced.
    translator.translate(&SessionUpdate::ToolCall(
        tool_call("call-1", "Bash").raw_input(Some(serde_json::json!({}))),
    ));
    let actions = translator.translate(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        "call-1",
        ToolCallUpdateFields::new()
            .status(ToolCallStatus::InProgress)
            .raw_input(Some(serde_json::json!({"command": "ls -la"}))),
    )));

    let Some(client_action::Action::UpdateTaskMessage(update)) = &actions[0].action else {
        panic!("expected the tool call to be updated, got {:?}", actions[0]);
    };
    // Updating anything but the arguments would clobber the tool's name.
    assert_eq!(
        update.mask.as_ref().expect("update carries a mask").paths,
        ["tool_call.call_mcp_tool.args"]
    );
    let Some(MessageKind::ToolCall(call)) = update
        .message
        .as_ref()
        .expect("update carries a message")
        .message
        .as_ref()
    else {
        panic!("expected a tool call message");
    };
    let Some(tool_call::Tool::CallMcpTool(mcp)) = &call.tool else {
        panic!("expected an MCP tool call");
    };
    assert!(matches!(
        mcp.args.as_ref().expect("call carries arguments").fields["command"].kind,
        Some(prost_types::value::Kind::StringValue(ref text)) if text == "ls -la"
    ));
}

#[test]
fn the_update_targets_the_message_the_announcement_created() {
    let mut translator = translator();

    translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Bash")));
    let actions = translator.translate(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        "call-1",
        ToolCallUpdateFields::new().raw_input(Some(serde_json::json!({"command": "ls"}))),
    )));

    let Some(client_action::Action::UpdateTaskMessage(update)) = &actions[0].action else {
        panic!("expected a message update");
    };
    assert_eq!(
        update
            .message
            .as_ref()
            .expect("update carries a message")
            .id,
        "msg-1"
    );
}

#[test]
fn an_update_can_carry_both_arguments_and_an_outcome() {
    let mut translator = translator();

    translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Bash")));
    let actions = translator.translate(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        "call-1",
        ToolCallUpdateFields::new()
            .status(ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({"command": "ls"})))
            .content(vec![ToolCallContent::Content(Content::new("file.txt"))]),
    )));

    // Dropping either would lose the arguments or the output.
    assert_eq!(actions.len(), 2);
    assert!(matches!(
        actions[0].action,
        Some(client_action::Action::UpdateTaskMessage(_))
    ));
    assert!(matches!(
        actions[1].action,
        Some(client_action::Action::AddMessagesToTask(_))
    ));
}

#[test]
fn an_update_carrying_neither_arguments_nor_an_outcome_renders_nothing() {
    let mut translator = translator();

    translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Bash")));
    let actions = translator.translate(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        "call-1",
        ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
    )));

    assert!(actions.is_empty());
}

#[test]
fn a_prompt_is_rendered_as_the_users_question() {
    let mut translator = translator();

    let actions = translator.user_prompt("what does this crate do?");

    let Some(client_action::Action::AddMessagesToTask(add)) = &actions[0].action else {
        panic!("expected an add action");
    };
    let message = add.messages.first().expect("action carries a message");
    let Some(MessageKind::UserQuery(query)) = &message.message else {
        panic!("expected a user query message");
    };
    assert_eq!(query.query, "what does this crate do?");
}

#[test]
fn a_prompt_closes_open_output_so_the_reply_lands_below_it() {
    let mut translator = translator();

    translator.translate(&agent_chunk("answering the first question"));
    translator.user_prompt("and another thing?");
    let reply = translator.translate(&agent_chunk("answering the second"));

    // Appending to the message opened before the prompt would place the new
    // reply above the question it answers.
    assert_eq!(action_kind(&reply[0]), "add");
}

#[test]
fn an_empty_prompt_renders_nothing() {
    let mut translator = translator();

    // Submitting an empty input is a stray keypress, not a question.
    assert!(translator.user_prompt("").is_empty());
}

#[test]
fn stamping_marks_each_added_message_with_the_turn() {
    let mut actions = user_query(&TaskId("task".to_owned()), "hello");
    for action in &mut actions {
        stamp_request_id(action, "turn-1");
    }
    let Some(client_action::Action::AddMessagesToTask(add)) = &actions[0].action else {
        panic!("a question is added as a message");
    };
    assert!(add.messages.iter().all(|message| message.request_id == "turn-1"));
}

#[test]
fn stamping_leaves_an_existing_request_id_alone() {
    let mut actions = user_query(&TaskId("task".to_owned()), "hello");
    for action in &mut actions {
        stamp_request_id(action, "turn-1");
        stamp_request_id(action, "turn-2");
    }
    let Some(client_action::Action::AddMessagesToTask(add)) = &actions[0].action else {
        panic!("a question is added as a message");
    };
    assert!(add.messages.iter().all(|message| message.request_id == "turn-1"));
}

#[test]
fn stamping_dates_each_added_message_once() {
    let first = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
    let later = first + std::time::Duration::from_secs(60);
    let mut actions = user_query(&TaskId("task".to_owned()), "hello");
    for action in &mut actions {
        stamp_time(action, first);
        stamp_time(action, later);
    }
    let Some(client_action::Action::AddMessagesToTask(add)) = &actions[0].action else {
        panic!("a question is added as a message");
    };
    // An undated message is restored as dated to the Unix epoch.
    assert!(add.messages.iter().all(|message| {
        message.timestamp.as_ref().map(|ts| ts.seconds) == Some(1_800_000_000)
    }));
}

#[test]
fn a_permission_dialog_does_not_share_the_id_of_the_call_it_asks_about() {
    let mut translator = translator();
    let call = translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Write")));
    let dialog = translator.request_permission(&permission_request("Write 1.txt"));

    // Warp finds an action by its id; a dialog sharing the call's id is found
    // in place of the call, and the question can then never be answered.
    let call_id = match &call[0].action {
        Some(client_action::Action::AddMessagesToTask(add)) => match &add.messages[0].message {
            Some(MessageKind::ToolCall(call)) => call.tool_call_id.clone(),
            _ => panic!("a tool call is added as a tool call message"),
        },
        _ => panic!("a tool call is added as a message"),
    };
    let dialog_id = match &dialog[0].action {
        Some(client_action::Action::AddMessagesToTask(add)) => match &add.messages[0].message {
            Some(MessageKind::ToolCall(call)) => call.tool_call_id.clone(),
            _ => panic!("a dialog is added as a tool call message"),
        },
        _ => panic!("a dialog is added as a message"),
    };
    assert_ne!(call_id, dialog_id);
}

#[test]
fn steering_is_used_only_with_an_agent_that_advertises_it() {
    use crate::session::advertises_steering;

    let meta = |value: serde_json::Value| value.as_object().cloned();
    assert!(advertises_steering(
        meta(serde_json::json!({ "steering": { "supported": true } })).as_ref()
    ));
    assert!(!advertises_steering(
        meta(serde_json::json!({ "steering": { "supported": false } })).as_ref()
    ));
    assert!(!advertises_steering(meta(serde_json::json!({ "goal": {} })).as_ref()));
    assert!(!advertises_steering(None));
}

#[test]
fn every_answer_to_a_follow_up_is_read() {
    use crate::session::{SteerOutcome, steer_outcome};

    let answer = |outcome: &str| steer_outcome(&serde_json::json!({ "outcome": outcome }));
    assert_eq!(answer("injected"), SteerOutcome::Injected);
    assert_eq!(answer("promptRequired"), SteerOutcome::PromptRequired);
    assert_eq!(answer("startedNewTurn"), SteerOutcome::StartedNewTurn);
    // Anything else was not delivered, so it is asked again later rather than lost.
    assert!(matches!(answer("failed"), SteerOutcome::Failed(_)));
    assert!(matches!(
        steer_outcome(&serde_json::json!(null)),
        SteerOutcome::Failed(_)
    ));
}

#[test]
fn a_goal_is_read_from_a_session_info_update() {
    use crate::session::goal_update;

    let meta = |value: serde_json::Value| value.as_object().cloned();
    let update = goal_update(
        meta(serde_json::json!({ "goal": {
            "objective": " ship the release ",
            "status": "paused",
            "iterations": 3,
            "tokensUsed": 1200,
            "tokenBudget": 5000,
            "controlMethod": "_session/goal",
        }}))
        .as_ref(),
    )
    .expect("the update is about the goal")
    .expect("a goal is set");
    assert_eq!(update.objective, "ship the release");
    assert_eq!(update.status, "paused");
    assert_eq!(update.iterations, Some(3));
    assert_eq!(update.tokens_used, Some(1200));
    assert_eq!(update.token_budget, Some(5000));

    // A cleared goal and an update about something else differ.
    assert_eq!(
        goal_update(meta(serde_json::json!({ "goal": null })).as_ref()),
        Some(None)
    );
    assert_eq!(goal_update(meta(serde_json::json!({ "title": "x" })).as_ref()), None);
}

#[test]
fn goal_actions_are_taken_from_the_handshake() {
    use crate::session::advertised_goal_actions;

    let meta = |value: serde_json::Value| value.as_object().cloned();
    assert_eq!(
        advertised_goal_actions(
            meta(serde_json::json!({ "goal": {
                "version": 1,
                "controlMethod": "_session/goal",
                "actions": ["set", "pause", "resume", "clear"],
            }}))
            .as_ref()
        ),
        ["set", "pause", "resume", "clear"]
    );
    // A goal controlled some other way is not one this client can drive.
    assert!(
        advertised_goal_actions(
            meta(serde_json::json!({ "goal": {
                "controlMethod": "_other/goal",
                "actions": ["set"],
            }}))
            .as_ref()
        )
        .is_empty()
    );
    assert!(advertised_goal_actions(None).is_empty());
}
