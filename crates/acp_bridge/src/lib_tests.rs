use agent_client_protocol::schema::v1::{
    Content, ContentChunk, PermissionOption, SessionUpdate, ToolCallContent, ToolCallUpdateFields,
    ToolKind,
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
    let args = mcp
        .args
        .expect("an announced call must carry an argument set");
    assert_eq!(
        tool::from_arguments(&struct_to_json(&args))
            .unwrap()
            .raw_input,
        None
    );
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
    assert_eq!(args.fields.len(), 4);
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
fn non_object_input_is_preserved_in_presentation() {
    let mut translator = translator();

    let actions = translator.translate(&SessionUpdate::ToolCall(
        tool_call("call-1", "Terminal").raw_input(Some(serde_json::json!("just a string"))),
    ));

    let Some(tool_call::Tool::CallMcpTool(mcp)) = added_tool_call(&actions[0]).tool else {
        panic!("expected an MCP tool call");
    };
    assert_eq!(
        tool::from_arguments(&struct_to_json(&mcp.args.unwrap()))
            .unwrap()
            .raw_input,
        Some(serde_json::json!("just a string"))
    );
}

#[test]
fn completion_produces_a_result_carrying_the_output() {
    let mut translator = translator();

    translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Terminal")));
    let actions = translator.translate(&finished("call-1", ToolCallStatus::Completed, "file.txt"));

    let result = added_tool_result(actions.last().unwrap());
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

    let Some(tool_call_result::Result::CallMcpTool(mcp)) =
        added_tool_result(actions.last().unwrap()).result
    else {
        panic!("expected an MCP tool result");
    };
    assert!(matches!(
        mcp.result,
        Some(call_mcp_tool_result::Result::Error(ref error)) if error.message == "command not found"
    ));
}

#[test]
fn progress_updates_refresh_presentation_without_finishing_the_call() {
    let mut translator = translator();

    translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Terminal")));
    let running = translator.translate(&finished("call-1", ToolCallStatus::InProgress, "working"));
    let pending = translator.translate(&finished("call-1", ToolCallStatus::Pending, ""));

    // A call still running has no outcome to show, and emitting one would put
    // a premature result block in the transcript.
    assert_eq!(running.len(), 1);
    assert_eq!(pending.len(), 1);
    let call = tool::from_arguments(&updated_args(&running[0])).unwrap();
    assert_eq!(call.status, ToolCallStatus::InProgress);
    assert_eq!(tool::result_text(&call), "working");
    assert_eq!(
        tool::from_arguments(&updated_args(&pending[0]))
            .unwrap()
            .status,
        ToolCallStatus::Pending
    );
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
fn a_permission_dialog_preserves_the_agents_title_and_reason() {
    let mut translator = translator();
    let mut request = permission_request("run command");
    request.meta = Some(serde_json::Map::from_iter([(
        "permission".to_owned(),
        serde_json::json!({
            "version": 1,
            "title": "Confirm command execution",
            "description": "Reason: this action requires explicit confirmation",
        }),
    )]));

    let actions = translator.request_permission(&request);

    assert_eq!(
        asked_question(&actions[0]).question,
        "Confirm command execution\n\nReason: this action requires explicit confirmation"
    );
}

#[test]
fn a_permission_reason_without_a_title_keeps_the_tool_heading() {
    let mut translator = translator();
    let mut request = permission_request("run command");
    request.meta = Some(serde_json::Map::from_iter([(
        "permission".to_owned(),
        serde_json::json!({
            "version": 1,
            "description": "Reason: explicit approval is required",
        }),
    )]));

    let actions = translator.request_permission(&request);

    assert_eq!(
        asked_question(&actions[0]).question,
        "Allow run command?\n\nReason: explicit approval is required"
    );
}

#[test]
fn a_permission_request_that_defaults_to_no_does_not_recommend_yes() {
    let mut translator = translator();
    let mut request = permission_request("run command");
    request.meta = Some(serde_json::Map::from_iter([(
        "permission".to_owned(),
        serde_json::json!({"version": 1, "defaultToNo": true}),
    )]));

    let actions = translator.request_permission(&request);

    assert_eq!(
        choices(&asked_question(&actions[0])).recommended_option_index,
        2
    );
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
fn a_status_update_refreshes_the_card_without_a_result() {
    let mut translator = translator();

    translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Bash")));
    let actions = translator.translate(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        "call-1",
        ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
    )));

    assert_eq!(actions.len(), 1);
    assert_eq!(
        tool::from_arguments(&updated_args(&actions[0]))
            .unwrap()
            .status,
        ToolCallStatus::InProgress
    );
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
    assert!(
        add.messages
            .iter()
            .all(|message| message.request_id == "turn-1")
    );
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
    assert!(
        add.messages
            .iter()
            .all(|message| message.request_id == "turn-1")
    );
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
    assert!(
        add.messages.iter().all(|message| {
            message.timestamp.as_ref().map(|ts| ts.seconds) == Some(1_800_000_000)
        })
    );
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
    assert!(!advertises_steering(
        meta(serde_json::json!({ "goal": {} })).as_ref()
    ));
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
    assert_eq!(
        goal_update(meta(serde_json::json!({ "title": "x" })).as_ref()),
        None
    );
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

/// A session update as Claude Code sends it, from JSON shaped like its live traffic.
fn update_from(json: serde_json::Value) -> SessionUpdate {
    serde_json::from_value(json).expect("not a session update")
}

/// The arguments an update-arguments action sets.
fn updated_args(action: &ClientAction) -> serde_json::Value {
    let Some(client_action::Action::UpdateTaskMessage(update)) = &action.action else {
        panic!("not an argument update: {action:?}");
    };
    let message = update.message.as_ref().expect("update carries no message");
    let Some(MessageKind::ToolCall(call)) = &message.message else {
        panic!("update is not for a tool call");
    };
    let Some(tool_call::Tool::CallMcpTool(tool)) = &call.tool else {
        panic!("update is not for an MCP-style call");
    };
    struct_to_json(tool.args.as_ref().expect("update carries no arguments"))
}

fn struct_to_json(value: &prost_types::Struct) -> serde_json::Value {
    serde_json::Value::Object(
        value
            .fields
            .iter()
            .map(|(key, value)| (key.clone(), prost_to_json(value)))
            .collect(),
    )
}

fn prost_to_json(value: &prost_types::Value) -> serde_json::Value {
    use prost_types::value::Kind;
    match &value.kind {
        Some(Kind::StringValue(text)) => text.clone().into(),
        Some(Kind::NumberValue(number)) => (*number).into(),
        Some(Kind::BoolValue(flag)) => (*flag).into(),
        Some(Kind::StructValue(fields)) => struct_to_json(fields),
        Some(Kind::ListValue(list)) => list.values.iter().map(prost_to_json).collect(),
        Some(Kind::NullValue(_)) | None => serde_json::Value::Null,
    }
}

fn subagent_call() -> SessionUpdate {
    update_from(serde_json::json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "toolu_parent",
        "title": "Task",
        "name": "Agent",
        "kind": "think",
        "status": "pending",
        "rawInput": {},
        "_meta": { "claudeCode": { "toolName": "Agent", "subagent": true } }
    }))
}

fn subagent_bash_call() -> SessionUpdate {
    update_from(serde_json::json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "toolu_child",
        "title": "ls -la && date",
        "name": "Bash",
        "kind": "execute",
        "status": "pending",
        "rawInput": { "command": "ls -la && date" },
        "_meta": { "claudeCode": { "toolName": "Bash", "parentToolUseId": "toolu_parent" } }
    }))
}

#[test]
fn a_subagents_tool_calls_show_in_its_card_not_the_conversation() {
    let mut translator = translator();
    let opened = translator.translate(&subagent_call());
    assert_eq!(opened.len(), 1);
    assert_eq!(action_kind(&opened[0]), "add");

    let child = translator.translate(&subagent_bash_call());
    assert_eq!(child.len(), 1, "a subagent's call redraws its card only");
    let args = updated_args(&child[0]);
    let steps = &args[SUBAGENT_PROGRESS_KEY]["steps"];
    assert_eq!(steps[0]["tool"], "Bash");
    assert_eq!(steps[0]["title"], "ls -la && date");
    assert_eq!(steps[0]["status"], "pending");

    let finished = translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "toolu_child",
        "status": "completed",
        "_meta": { "claudeCode": { "toolName": "Bash", "parentToolUseId": "toolu_parent" } }
    })));
    let args = updated_args(&finished[0]);
    assert_eq!(
        args[SUBAGENT_PROGRESS_KEY]["steps"][0]["status"],
        "completed"
    );
}

#[test]
fn a_subagents_prose_becomes_its_activity_rather_than_conversation_text() {
    let mut translator = translator();
    translator.translate(&subagent_call());

    let chunk = update_from(serde_json::json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": "The directory is empty.\n" },
        "_meta": { "claudeCode": { "parentToolUseId": "toolu_parent" } }
    }));
    let actions = translator.translate(&chunk);
    assert_eq!(actions.len(), 1);
    let args = updated_args(&actions[0]);
    assert_eq!(
        args[SUBAGENT_PROGRESS_KEY]["activity"],
        "The directory is empty."
    );

    // The parent's own prose still opens a message of its own.
    let own = translator.translate(&agent_chunk("done"));
    assert_eq!(action_kind(&own[0]), "add");
    assert_eq!(action_text(&own[0]), "done");
}

#[test]
fn a_finished_subagents_card_keeps_its_input_and_summary() {
    let mut translator = translator();
    translator.translate(&subagent_call());
    translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "toolu_parent",
        "rawInput": { "description": "List probe dir", "subagent_type": "general-purpose" },
        "_meta": { "claudeCode": { "toolName": "Agent", "subagent": true } }
    })));

    let done = translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "toolu_parent",
        "status": "completed",
        "_meta": { "claudeCode": {
            "toolName": "Agent",
            "toolResponse": {
                "agentType": "general-purpose",
                "totalDurationMs": 5700,
                "totalTokens": 16976,
                "totalToolUseCount": 1,
                "prompt": "not kept"
            }
        } }
    })));
    let args = updated_args(&done[0]);
    assert_eq!(args["description"], "List probe dir");
    let summary = &args[SUBAGENT_PROGRESS_KEY]["summary"];
    assert_eq!(summary["totalDurationMs"], 5700.0);
    assert_eq!(summary["totalToolUseCount"], 1.0);
    assert!(summary.get("prompt").is_none());
    assert!(done.len() == 2, "the result is still recorded");
}

#[test]
fn a_nested_subagents_calls_belong_to_the_outermost_card() {
    let mut translator = translator();
    translator.translate(&subagent_call());
    translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "toolu_nested",
        "title": "Task",
        "name": "Agent",
        "kind": "think",
        "status": "pending",
        "_meta": { "claudeCode": { "toolName": "Agent", "subagent": true, "parentToolUseId": "toolu_parent" } }
    })));
    let grandchild = translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "toolu_grandchild",
        "title": "Read file",
        "name": "Read",
        "kind": "read",
        "status": "pending",
        "_meta": { "claudeCode": { "toolName": "Read", "parentToolUseId": "toolu_nested" } }
    })));
    let args = updated_args(&grandchild[0]);
    let steps = args[SUBAGENT_PROGRESS_KEY]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[1]["tool"], "Read");
}

fn plan(entries: &[(&str, &str)]) -> SessionUpdate {
    update_from(serde_json::json!({
        "sessionUpdate": "plan",
        "entries": entries
            .iter()
            .map(|(content, status)| serde_json::json!({
                "content": content,
                "priority": "medium",
                "status": status
            }))
            .collect::<Vec<_>>()
    }))
}

/// The todo operations actions carry, by name, with the titles or ids each names. A list
/// rewritten in place reads as "rewrite".
fn todo_operations(actions: &[ClientAction]) -> Vec<(&'static str, Vec<String>)> {
    use warp_multi_agent_api::message::update_todos::Operation;
    actions
        .iter()
        .filter_map(|action| match &action.action {
            Some(client_action::Action::AddMessagesToTask(add)) => {
                add.messages.first().map(|message| (false, message.clone()))
            }
            Some(client_action::Action::UpdateTaskMessage(update)) => {
                update.message.clone().map(|message| (true, message))
            }
            _ => None,
        })
        .filter_map(|(is_rewrite, message)| match message.message {
            Some(MessageKind::UpdateTodos(update)) => update.operation.map(|op| (is_rewrite, op)),
            _ => None,
        })
        .map(|(is_rewrite, operation)| match operation {
            Operation::CreateTodoList(create) => (
                if is_rewrite { "rewrite" } else { "create" },
                create.initial_todos.into_iter().map(|t| t.title).collect(),
            ),
            Operation::UpdatePendingTodos(update) => (
                "pending",
                update
                    .updated_pending_todos
                    .into_iter()
                    .map(|t| t.title)
                    .collect(),
            ),
            Operation::MarkTodosCompleted(mark) => ("completed", mark.todo_ids),
        })
        .collect()
}

#[test]
fn a_plan_becomes_a_todo_list_with_the_current_entry_first() {
    let mut translator = translator();
    let actions = translator.translate(&plan(&[
        ("Read the code", "completed"),
        ("Write the fix", "pending"),
        ("Run the tests", "in_progress"),
    ]));
    let operations = todo_operations(&actions);
    assert_eq!(
        operations,
        vec![
            (
                "create",
                vec![
                    "Read the code".to_owned(),
                    "Run the tests".to_owned(),
                    "Write the fix".to_owned()
                ]
            ),
            ("completed", vec![todo_id("Read the code")]),
        ]
    );
}

#[test]
fn starting_on_an_entry_does_not_draw_the_list_again() {
    let mut translator = translator();
    translator.translate(&plan(&[("A", "pending"), ("B", "pending")]));
    let actions = translator.translate(&plan(&[("A", "in_progress"), ("B", "pending")]));
    assert!(todo_operations(&actions).is_empty());
}

#[test]
fn a_later_plan_marks_only_what_is_newly_done() {
    let mut translator = translator();
    translator.translate(&plan(&[("A", "completed"), ("B", "in_progress")]));
    let operations =
        todo_operations(&translator.translate(&plan(&[("A", "completed"), ("B", "completed")])));
    assert_eq!(operations, vec![("completed", vec![todo_id("B")])]);
}

#[test]
fn entries_added_one_at_a_time_rewrite_one_list() {
    let mut translator = translator();
    translator.translate(&plan(&[("A", "pending")]));
    let operations =
        todo_operations(&translator.translate(&plan(&[("A", "pending"), ("B", "pending")])));
    assert_eq!(
        operations,
        vec![("rewrite", vec!["A".to_owned(), "B".to_owned()])]
    );
}

#[test]
fn a_background_subagent_finishes_when_the_agent_is_woken_after_its_last_word() {
    let mut translator = translator();
    translator.translate(&subagent_call());
    translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "toolu_other",
        "title": "Task",
        "name": "Agent",
        "kind": "think",
        "status": "pending",
        "_meta": { "claudeCode": { "toolName": "Agent", "subagent": true } }
    })));
    translator.translate(&subagent_bash_call());
    translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "toolu_child",
        "status": "completed",
        "_meta": { "claudeCode": { "toolName": "Bash", "parentToolUseId": "toolu_parent" } }
    })));
    translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": "Monday" },
        "_meta": { "claudeCode": { "parentToolUseId": "toolu_parent" } }
    })));

    let woken = translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "usage_update",
        "used": 1,
        "size": 10,
        "_meta": { "_claude/origin": { "kind": "task-notification" } }
    })));
    assert_eq!(
        woken.len(),
        1,
        "only the subagent that had its last word finishes"
    );
    assert!(updated_args(&woken[0])[SUBAGENT_PROGRESS_KEY]["finished_at_ms"].is_number());

    let ordinary = translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "usage_update",
        "used": 1,
        "size": 10
    })));
    assert!(ordinary.is_empty());
}

fn codex_subagent_event(call_id: &str, thread: &str, activity: &str) -> SessionUpdate {
    update_from(serde_json::json!({
        "sessionUpdate": "tool_call",
        "toolCallId": call_id,
        "title": format!("{activity} subagent quick"),
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "agentThreadId": thread, "agentPath": "/root/quick", "activityKind": activity },
        "_meta": { "codex": { "subagent": { "threadId": thread, "path": "/root/quick", "activity": activity } } }
    }))
}

#[test]
fn a_codex_subagent_is_one_row_from_start_to_end() {
    let mut translator = translator();
    let started = translator.translate(&codex_subagent_event("call_1", "thread-1", "started"));
    assert_eq!(action_kind(&started[0]), "add");

    let completed = translator.translate(&codex_subagent_event(
        "subagent-completed-1",
        "thread-1",
        "completed",
    ));
    assert_eq!(
        completed.len(),
        1,
        "the end updates the row rather than adding one"
    );
    let args = updated_args(&completed[0]);
    assert_eq!(args["description"], "quick");
    assert_eq!(args["subagent_type"], "Codex");
    assert_eq!(args[SUBAGENT_PROGRESS_KEY]["codex_thread"], "thread-1");
    assert!(args[SUBAGENT_PROGRESS_KEY]["finished_at_ms"].is_number());
}

#[test]
fn codex_waiting_on_its_subagents_draws_nothing() {
    let mut translator = translator();
    let wait = update_from(serde_json::json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "call_wait",
        "title": "wait",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "status": "inProgress" },
        "_meta": { "codex": { "collaboration": { "tool": "wait" } } }
    }));
    assert!(translator.translate(&wait).is_empty());
}

#[test]
fn a_codex_subagent_first_heard_from_mid_run_still_gets_a_row() {
    let mut translator = translator();
    let interacted =
        translator.translate(&codex_subagent_event("call_2", "thread-1", "interacted"));
    assert_eq!(action_kind(&interacted[0]), "add");
    let completed = translator.translate(&codex_subagent_event(
        "subagent-completed-2",
        "thread-1",
        "completed",
    ));
    assert_eq!(completed.len(), 1, "the end updates the row it was given");
    assert!(updated_args(&completed[0])[SUBAGENT_PROGRESS_KEY]["finished_at_ms"].is_number());

    // Handed more work, the same subagent is at work again in the same row.
    let again = translator.translate(&codex_subagent_event("call_3", "thread-1", "interacted"));
    assert_eq!(again.len(), 1);
    assert!(updated_args(&again[0])[SUBAGENT_PROGRESS_KEY]["finished_at_ms"].is_null());
}

#[test]
fn a_codex_subagent_handed_work_in_a_later_turn_gets_a_row_there() {
    let mut translator = translator();
    translator.translate(&codex_subagent_event("call_1", "thread-1", "started"));
    translator.translate(&codex_subagent_event(
        "subagent-completed-1",
        "thread-1",
        "completed",
    ));
    translator.end_turn();
    let again = translator.translate(&codex_subagent_event("call_2", "thread-1", "interacted"));
    assert_eq!(action_kind(&again[0]), "add");
}

#[test]
fn completion_without_content_keeps_the_last_streamed_output() {
    let mut translator = translator();
    translator.translate(&SessionUpdate::ToolCall(tool_call("call-1", "Terminal")));
    translator.translate(&finished(
        "call-1",
        ToolCallStatus::InProgress,
        "complete output",
    ));

    let actions = translator.translate(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        "call-1",
        ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
    )));

    let call = tool::from_arguments(&updated_args(&actions[0])).unwrap();
    assert_eq!(tool::result_text(&call), "complete output");
    let Some(tool_call_result::Result::CallMcpTool(result)) = added_tool_result(&actions[1]).result
    else {
        panic!("expected MCP result");
    };
    assert!(
        matches!(result.result, Some(call_mcp_tool_result::Result::Success(ref success)) if matches!(&success.results[0].result, Some(success::result::Result::Text(text)) if text.text == "complete output"))
    );
}

#[test]
fn structured_diff_updates_survive_message_serialization() {
    let mut translator = translator();
    translator.translate(&SessionUpdate::ToolCall(
        ToolCall::new("edit-1", "Edit").kind(ToolKind::Edit),
    ));
    let actions = translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "edit-1", "status": "completed",
        "content": [{"type": "diff", "path": "/src/main.rs", "oldText": "before", "newText": "after"}]
    })));
    let call = tool::from_arguments(&updated_args(&actions[0])).unwrap();
    assert!(
        matches!(&call.content[0], ToolCallContent::Diff(diff) if diff.old_text.as_deref() == Some("before") && diff.new_text == "after")
    );
}

#[test]
fn agent_image_messages_get_a_completed_read_only_card() {
    let mut translator = translator();
    let actions = translator.translate(&update_from(serde_json::json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "image", "data": "aGVsbG8=", "mimeType": "image/png"}
    })));
    let Some(tool_call::Tool::CallMcpTool(mcp)) = added_tool_call(&actions[0]).tool else {
        panic!("expected MCP transport");
    };
    let call = tool::from_arguments(&struct_to_json(&mcp.args.unwrap())).unwrap();
    assert_eq!(call.status, ToolCallStatus::Completed);
    assert!(
        matches!(&call.content[0], ToolCallContent::Content(content) if matches!(&content.content, ContentBlock::Image(image) if image.data == "aGVsbG8="))
    );
    assert_eq!(actions.len(), 2);
}

#[test]
fn presentation_keeps_exact_integers_through_protobuf_storage() {
    let mut translator = translator();
    let actions = translator.translate(&SessionUpdate::ToolCall(
        ToolCall::new("read-1", "Read")
            .kind(ToolKind::Read)
            .locations(vec![
                agent_client_protocol::schema::v1::ToolCallLocation::new("/src/main.rs").line(25),
            ])
            .raw_input(serde_json::json!({"offset": 25, "id": 9007199254740993_u64})),
    ));
    let Some(tool_call::Tool::CallMcpTool(mcp)) = added_tool_call(&actions[0]).tool else {
        panic!("expected MCP transport");
    };
    let call = tool::from_arguments(&struct_to_json(&mcp.args.unwrap())).unwrap();
    assert_eq!(call.locations[0].line, Some(25));
    assert_eq!(
        call.raw_input.unwrap()["id"].as_u64(),
        Some(9007199254740993)
    );
}

#[test]
fn terminal_updates_persist_without_emitting_a_tool_result() {
    use agent_client_protocol::schema::v1::Terminal;
    let mut translator = translator();
    translator.translate(&SessionUpdate::ToolCall(
        tool_call("pty", "Terminal")
            .content(vec![ToolCallContent::Terminal(Terminal::new("terminal-1"))]),
    ));
    translator.translate(&SessionUpdate::ToolCall(tool_call("other", "Unrelated")));
    let snapshot = serde_json::json!({ "output": "hello", "screen": "hello", "truncated": false });

    let actions = translator.terminal_output("terminal-1", snapshot.clone());

    assert_eq!(actions.len(), 1);
    let call = tool::from_arguments(&updated_args(&actions[0])).unwrap();
    assert_eq!(call.tool_call_id.to_string(), "pty");
    assert_eq!(call.status, ToolCallStatus::Pending);
    assert_eq!(
        call.meta.unwrap()[tool::TERMINAL_OUTPUT_KEY]["terminal-1"],
        snapshot
    );
    assert!(
        translator
            .terminal_output("terminal-1", snapshot)
            .is_empty()
    );
    assert!(
        translator
            .terminal_output("missing", serde_json::json!({}))
            .is_empty()
    );
}

#[test]
fn background_terminal_updates_keep_the_original_message_after_a_new_turn() {
    use agent_client_protocol::schema::v1::Terminal;
    let mut translator = translator();
    translator.translate(&SessionUpdate::ToolCall(
        tool_call("pty", "Terminal")
            .content(vec![ToolCallContent::Terminal(Terminal::new("terminal-1"))]),
    ));
    translator.end_turn();
    translator.translate(&SessionUpdate::ToolCall(tool_call("pty", "Next turn")));

    let actions = translator.terminal_output(
        "terminal-1",
        serde_json::json!({ "output": "background completed" }),
    );

    assert_eq!(actions.len(), 1);
    let Some(client_action::Action::UpdateTaskMessage(update)) = &actions[0].action else {
        panic!("expected arguments update")
    };
    assert_eq!(update.message.as_ref().unwrap().id, "msg-1");
    let call = tool::from_arguments(&updated_args(&actions[0])).unwrap();
    assert_eq!(call.title, "Terminal");
}

#[test]
fn terminal_snapshots_replace_unsupported_metadata_and_survive_completion() {
    use agent_client_protocol::schema::v1::Terminal;
    let mut translator = translator();
    let mut call = tool_call("pty", "Terminal")
        .content(vec![ToolCallContent::Terminal(Terminal::new("terminal-1"))]);
    call.meta = Some(
        serde_json::from_value(serde_json::json!({ tool::TERMINAL_OUTPUT_KEY: "unsupported" }))
            .unwrap(),
    );
    translator.translate(&SessionUpdate::ToolCall(call));
    let snapshot = serde_json::json!({ "output": "final output" });
    assert_eq!(
        translator
            .terminal_output("terminal-1", snapshot.clone())
            .len(),
        1
    );
    let fields = ToolCallUpdateFields::new().status(ToolCallStatus::Completed);

    let actions = translator.translate(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        "pty", fields,
    )));

    let call = tool::from_arguments(&updated_args(&actions[0])).unwrap();
    assert_eq!(
        call.meta.unwrap()[tool::TERMINAL_OUTPUT_KEY]["terminal-1"],
        snapshot
    );
    assert_eq!(call.status, ToolCallStatus::Completed);
}

#[test]
fn an_agent_error_keeps_the_cause_it_put_in_data() {
    use crate::session::describe_error;

    let error = agent_client_protocol::Error::new(-32603, "Internal error")
        .data(serde_json::json!({ "reason": "usage limit reached" }));

    let described = describe_error(&error);

    assert!(described.starts_with("Internal error"));
    assert!(described.contains("usage limit reached"));
}

#[test]
fn an_agent_error_drops_data_that_repeats_its_message() {
    use crate::session::describe_error;

    let error = agent_client_protocol::Error::new(-32603, "Internal error")
        .data(serde_json::json!("Internal error"));

    assert_eq!(describe_error(&error), "Internal error");
}

#[test]
fn a_long_agent_error_is_cut_on_a_character_boundary() {
    use crate::session::describe_error;

    let error = agent_client_protocol::Error::new(-32603, "额".repeat(1500));

    let described = describe_error(&error);

    assert_eq!(described.chars().count(), 1001);
    assert!(described.ends_with('…'));
}
