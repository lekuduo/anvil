use agent_client_protocol::schema::v1::{ContentChunk, SessionUpdate};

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
