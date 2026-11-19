use agent_client_protocol::schema::v1::{
    Content, Diff, ImageContent, ResourceLink, ToolCallUpdateFields,
};

use super::*;

#[test]
fn presentation_round_trip_preserves_original_input_and_structured_content() {
    let call = ToolCall::new("edit-1", "Update main")
        .name("Edit")
        .kind(ToolKind::Edit)
        .raw_input(json!({PRESENTATION_KEY: "original", "old_string": "old"}))
        .locations(vec![ToolCallLocation::new("/project/main.rs").line(8)])
        .content(vec![
            Diff::new("/project/main.rs", "new").old_text("old").into(),
        ]);
    assert_eq!(from_arguments(&arguments(&call)), Some(call));
}

#[test]
fn non_object_arguments_survive_restoration() {
    let call = ToolCall::new("read-1", "Read").raw_input(json!(["a", "b"]));
    assert_eq!(
        from_arguments(&arguments(&call)).unwrap().raw_input,
        Some(json!(["a", "b"]))
    );
}

#[test]
fn unknown_presentation_versions_fall_back() {
    assert_eq!(
        from_arguments(&json!({PRESENTATION_KEY: {"version": 2, "call": {}}})),
        None
    );
}

#[test]
fn status_only_completion_keeps_previous_output() {
    let mut call = ToolCall::new("cmd-1", "Run").content(vec![ToolCallContent::Content(
        Content::new("previous output"),
    )]);
    call.update(ToolCallUpdateFields::new().status(ToolCallStatus::Completed));
    assert_eq!(result_text(&call), "previous output");
}

#[test]
fn protocol_kind_takes_precedence_over_a_misleading_tool_name() {
    let call = ToolCall::new("1", "tool").name("Bash").kind(ToolKind::Read);
    assert_eq!(display_kind(&call), DisplayKind::File);
}

#[test]
fn unknown_tools_keep_the_generic_fallback() {
    assert_eq!(
        display_kind(&ToolCall::new("1", "custom")),
        DisplayKind::Other
    );
}

#[test]
fn command_summary_uses_the_actual_command() {
    let call = ToolCall::new("1", "Execute command")
        .name("exec_command")
        .raw_input(json!({"cmd": "rg --files src"}));
    assert_eq!(summary(&call), "rg --files src");
}

#[test]
fn diff_preserves_both_versions_for_the_native_editor() {
    let call = ToolCall::new("1", "Edit").content(vec![
        Diff::new("/a.rs", "after\n").old_text("before\n").into(),
    ]);
    assert_eq!(
        display_blocks(&call),
        vec![DisplayBlock::Text {
            title: "/a.rs".to_owned(),
            text: "after\n".to_owned(),
            path: Some("/a.rs".to_owned()),
            line: None,
            base: Some("before\n".to_owned())
        }]
    );
}

#[test]
fn image_payload_is_preserved_without_turning_it_into_json_text() {
    let call = ToolCall::new("1", "Image").content(vec![ToolCallContent::Content(Content::new(
        ContentBlock::Image(ImageContent::new("aGVsbG8=", "image/png")),
    ))]);
    assert_eq!(
        display_blocks(&call),
        vec![DisplayBlock::Image {
            data: "aGVsbG8=".to_owned(),
            mime_type: "image/png".to_owned()
        }]
    );
}

#[test]
fn resource_links_keep_their_title_and_uri() {
    let call =
        ToolCall::new("1", "Resource").content(vec![ToolCallContent::Content(Content::new(
            ContentBlock::ResourceLink(ResourceLink::new("readme", "https://example.com/readme")),
        ))]);
    assert_eq!(
        display_blocks(&call),
        vec![DisplayBlock::Link {
            label: "readme".to_owned(),
            uri: "https://example.com/readme".to_owned(),
            line: None
        }]
    );
}

#[test]
fn command_streams_are_separate_and_duplicate_output_is_not_repeated() {
    let call = ToolCall::new("1", "Run")
        .content(vec![ToolCallContent::Content(Content::new("out"))])
        .raw_output(json!({"stdout": "out", "stderr": "err", "exit_code": 2}));
    assert_eq!(
        display_blocks(&call),
        vec![
            text_block("Output", "out"),
            text_block("stderr", "err"),
            text_block("Exit status", "2")
        ]
    );
}

#[test]
fn file_locations_supply_the_language_path_and_starting_line() {
    let call = ToolCall::new("1", "Read")
        .kind(ToolKind::Read)
        .locations(vec![ToolCallLocation::new("/a.rs").line(20)])
        .content(vec![ToolCallContent::Content(Content::new(
            "fn main() {}\n",
        ))]);
    assert_eq!(
        display_blocks(&call),
        vec![
            DisplayBlock::Link {
                label: "/a.rs".to_owned(),
                uri: "/a.rs".to_owned(),
                line: Some(20)
            },
            DisplayBlock::Text {
                title: "Output".to_owned(),
                text: "fn main() {}\n".to_owned(),
                path: Some("/a.rs".to_owned()),
                line: Some(20),
                base: None
            }
        ]
    );
}

#[test]
fn ordinary_mcp_calls_keep_json_tree_rendering() {
    let call = ToolCall::new("mcp-1", "Database query")
        .raw_input(json!({"sql": "select 1"}))
        .raw_output(json!({"rows": [1]}));
    assert!(!has_native_presentation(&call));
}

#[test]
fn structured_web_results_provide_links_without_losing_output() {
    let call = ToolCall::new("web-1", "Search")
        .kind(ToolKind::Fetch)
        .raw_output(json!({"results": [{"title": "Docs", "url": "https://example.com/docs"}]}));
    let blocks = display_blocks(&call);
    assert_eq!(
        blocks[0],
        DisplayBlock::Link {
            label: "Docs".to_owned(),
            uri: "https://example.com/docs".to_owned(),
            line: None
        }
    );
    assert!(
        matches!(&blocks[1], DisplayBlock::Text { text, .. } if text.contains("https://example.com/docs"))
    );
}

#[test]
fn structured_search_results_keep_file_and_line() {
    let call = ToolCall::new("search-1", "Search")
        .kind(ToolKind::Search)
        .raw_output(json!({"matches": [{"path": "/src/main.rs", "line_number": 23}]}));
    assert_eq!(
        display_blocks(&call)[0],
        DisplayBlock::Link {
            label: "/src/main.rs".to_owned(),
            uri: "/src/main.rs".to_owned(),
            line: Some(23)
        }
    );
}

#[test]
fn a_codex_mcp_call_is_not_shown_as_a_command() {
    let call = ToolCall::new("mcp-1", "mcp.slack.send_message")
        .kind(ToolKind::Execute)
        .raw_input(json!({"channel": "general", "text": "hi"}));

    assert_eq!(
        mcp_tool(&call),
        Some(("slack".to_owned(), "send_message".to_owned()))
    );
    assert_eq!(display_kind(&call), DisplayKind::Other);
    assert_eq!(summary(&call), "slack · send_message");
}

#[test]
fn a_claude_mcp_call_is_recognized_by_its_name() {
    let call = ToolCall::new("mcp-2", "Send message")
        .name("mcp__github__create_issue")
        .kind(ToolKind::Other);

    assert_eq!(
        mcp_tool(&call),
        Some(("github".to_owned(), "create_issue".to_owned()))
    );
}

#[test]
fn an_mcp_call_described_in_its_input_is_recognized() {
    let call = ToolCall::new("mcp-3", "Call tool")
        .raw_input(json!({"server": "linear", "tool": "list_issues", "arguments": {}}));

    assert_eq!(
        mcp_tool(&call),
        Some(("linear".to_owned(), "list_issues".to_owned()))
    );
}

#[test]
fn a_shell_command_that_mentions_mcp_stays_a_command() {
    let call = ToolCall::new("cmd-9", "mcp.sh --help")
        .kind(ToolKind::Execute)
        .raw_input(json!({"command": "mcp.sh --help"}));

    assert_eq!(mcp_tool(&call), None);
    assert_eq!(display_kind(&call), DisplayKind::Command);
}
