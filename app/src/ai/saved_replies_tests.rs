use super::*;

#[test]
fn a_reply_is_titled_by_its_questions_first_line() {
    assert_eq!(title_for("\n  why is this slow?\nmore"), "why is this slow?");
    assert_eq!(title_for(""), "Untitled");
    assert_eq!(title_for(&"a".repeat(90)).chars().count(), 81);
}

#[test]
fn search_looks_in_the_title_question_and_reply() {
    let reply = SavedReply {
        id: "1".to_owned(),
        exchange_id: "e".to_owned(),
        conversation_id: None,
        title: "Subagents".to_owned(),
        question: "why".to_owned(),
        answer: "Uses `EntryDispatch`".to_owned(),
        cwd: None,
        saved_at_ms: 0,
    };
    assert!(reply.matches(""));
    assert!(reply.matches("entrydispatch"));
    assert!(reply.matches("subagent"));
    assert!(!reply.matches("missing"));
}
