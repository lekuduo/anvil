use super::*;

#[test]
fn media_payloads_are_bounded_before_decoding() {
    assert_eq!(decode_media("aGVsbG8="), Some(b"hello".to_vec()));
    assert_eq!(decode_media("not base64!"), None);
    assert_eq!(decode_media(&"A".repeat(MAX_MEDIA_BYTES * 4 / 3 + 5)), None);
}

#[test]
fn links_only_open_files_or_web_pages() {
    assert!(!is_web_url("javascript:alert(1)"));
    assert!(!is_web_url("https:relative"));
    assert!(is_web_url("https://example.com/docs"));
    assert!(local_location("mcp://server/resource", None).is_none());
    assert!(local_location("relative/file.rs", Some(10)).is_none());
}

#[test]
fn file_uris_keep_the_target_line() {
    let target = std::env::temp_dir().join("anvil-acp-test.rs");
    let uri = url::Url::from_file_path(&target).unwrap();
    let (path, location) = local_location(uri.as_str(), Some(12)).unwrap();
    assert_eq!(path, target);
    assert_eq!(location.unwrap().line_num, 12);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn acp_media_cards_mount_native_children_and_retain_terminal_history_on_update() {
    use warpui::App;
    use warpui::platform::WindowStyle;

    use crate::ai::acp_sessions::AcpSessions;

    App::test((), |mut app| async move {
        crate::test_util::terminal::initialize_app_for_terminal_view(&mut app);
        app.add_singleton_model(|_| AcpSessions::new());
        let call: ToolCall = serde_json::from_value(serde_json::json!({
            "toolCallId": "media", "title": "Media", "status": "completed",
            "content": [
                { "type": "terminal", "terminalId": "saved-terminal" },
                { "type": "content", "content": { "type": "audio", "data": "aGVsbG8=", "mimeType": "audio/wav" } }
            ],
            "_meta": { "anvil_terminal_outputs": { "saved-terminal": { "screen": "saved output", "output": "saved output" } } }
        })).unwrap();
        let (_, view) = app.add_window(WindowStyle::NotStealFocus, |ctx| {
            AcpToolView::new(call.clone(), false, AIConversationId::new(), ctx)
        });
        view.update(&mut app, |view, ctx| {
            view.handle_action(&AcpToolAction::ToggleExpanded, ctx)
        });
        let original_terminal = view.read(&app, |view, ctx| {
            assert!(view.parts[1].audio.is_some());
            let terminal = view.parts[0].terminal.as_ref().unwrap();
            terminal.read(ctx, |terminal, _| {
                assert_eq!(terminal.full_output(), "saved output")
            });
            terminal.clone()
        });
        let mut updated = call;
        updated.meta.as_mut().unwrap()[tool::TERMINAL_OUTPUT_KEY]["saved-terminal"] =
            serde_json::json!({ "screen": "later output", "output": "later output" });
        view.update(&mut app, |view, ctx| view.update(updated, ctx));
        view.read(&app, |view, ctx| {
            assert_eq!(
                view.parts[0].terminal.as_ref().unwrap().id(),
                original_terminal.id()
            );
            original_terminal.read(ctx, |terminal, _| {
                assert_eq!(terminal.full_output(), "later output")
            });
            let _ = view.render(ctx);
        });
        view.update(&mut app, |view, ctx| {
            view.handle_action(&AcpToolAction::ToggleExpanded, ctx)
        });
        original_terminal.read(&app, |terminal, ctx| {
            assert!(
                !terminal
                    .keymap_context(ctx)
                    .set
                    .contains("AcpTerminalControl")
            )
        });
    });
}
