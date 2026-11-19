use super::*;

#[test]
fn retained_output_never_splits_utf8_characters() {
    let mut output = Output::new(5);
    output.append("ab你好".as_bytes());
    assert_eq!(output.snapshot().output, "好");
    assert!(output.snapshot().truncated);
}

#[test]
fn utf8_bytes_split_across_reads_reassemble() {
    let mut output = Output::new(20);
    output.append(&[0xe4, 0xbd]);
    output.append(&[0xa0]);
    assert_eq!(output.snapshot().output, "你");
}

#[test]
fn ansi_screen_updates_replace_existing_cells() {
    let mut output = Output::new(100);
    output.append(b"old\rnew\x1b[31m!\x1b[0m");
    assert_eq!(output.snapshot().screen, "new!");
}

#[test]
fn zero_output_limit_retains_no_bytes() {
    let mut output = Output::new(0);
    output.append(b"output");
    assert_eq!(output.snapshot().output, "");
    assert!(output.snapshot().truncated);
}

#[test]
fn terminals_reject_unknown_sessions() {
    let host = TerminalHost::new(std::env::temp_dir());
    host.bind("owner");
    assert!(
        host.create(CreateTerminalRequest::new("other", "does-not-run"))
            .is_err()
    );
    assert!(host.request_terminal("other", "unknown").is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn an_interactive_pty_accepts_input_and_reports_exit_status() {
    let host = TerminalHost::new(std::env::temp_dir());
    host.bind("test");
    let id = host
        .create(CreateTerminalRequest::new("test", "/bin/sh").args(vec![
            "-c".into(),
            "test -t 0 || exit 9; read -r answer; printf 'reply:%s' \"$answer\"; exit 7".into(),
        ]))
        .unwrap();
    let terminal = host.get(&id).unwrap();
    terminal.write(b"hello\n").unwrap();
    let status = tokio::time::timeout(Duration::from_secs(5), terminal.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.exit_code, Some(7));
    assert!(terminal.snapshot().output.contains("reply:hello"));
    host.release(&id).unwrap();
    assert!(host.get(&id).is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn resizing_changes_the_child_terminal_dimensions() {
    let host = TerminalHost::new(std::env::temp_dir());
    host.bind("test");
    let id = host
        .create(
            CreateTerminalRequest::new("test", "/bin/sh")
                .args(vec!["-c".into(), "read -r gate; stty size".into()]),
        )
        .unwrap();
    let terminal = host.get(&id).unwrap();
    terminal.resize(40, 100).unwrap();
    terminal.write(b"go\n").unwrap();
    tokio::time::timeout(Duration::from_secs(5), terminal.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(terminal.snapshot().screen.contains("40 100"));
}

#[cfg(unix)]
#[tokio::test]
async fn kill_stops_a_process_that_ignores_hangup() {
    let host = TerminalHost::new(std::env::temp_dir());
    host.bind("test");
    let id = host
        .create(
            CreateTerminalRequest::new("test", "/bin/sh")
                .args(vec!["-c".into(), "trap '' HUP; read -r answer".into()]),
        )
        .unwrap();
    let terminal = host.get(&id).unwrap();
    terminal.kill().unwrap();
    let status = tokio::time::timeout(Duration::from_secs(5), terminal.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.signal.is_some());
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_terminates_processes_even_with_a_ui_handle() {
    let host = TerminalHost::new(std::env::temp_dir());
    host.bind("test");
    let id = host
        .create(
            CreateTerminalRequest::new("test", "/bin/sh")
                .args(vec!["-c".into(), "read -r answer".into()]),
        )
        .unwrap();
    let terminal = host.get(&id).unwrap();
    host.shutdown();
    tokio::time::timeout(Duration::from_secs(5), terminal.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(terminal.write(b"too late").is_err());
}

#[test]
fn keyboard_encoding_respects_terminal_modes_and_control_characters() {
    assert_eq!(
        key_input("up", "", false, false, false).as_deref(),
        Some("\x1b[A")
    );
    assert_eq!(
        key_input("up", "", false, false, true).as_deref(),
        Some("\x1bOA")
    );
    assert_eq!(
        key_input("c", "c", true, false, false).as_deref(),
        Some("\x03")
    );
    assert_eq!(
        key_input("space", " ", true, false, false).as_deref(),
        Some("\0")
    );
    assert_eq!(
        key_input("x", "x", false, true, false).as_deref(),
        Some("\x1bx")
    );
    assert_eq!(
        key_input("f12", "", false, false, false).as_deref(),
        Some("\x1b[24~")
    );
    assert_eq!(
        key_input("unknown", "你好", false, false, false).as_deref(),
        Some("你好")
    );
    assert_eq!(key_input("unknown", "", false, false, false), None);
}

#[test]
fn visual_snapshots_preserve_modes_without_copying_the_transcript() {
    let mut output = Output::new(100);
    output.append(b"hello\x1b[?1h\x1b[?2004h");
    let snapshot = output.snapshot_with_output(false);
    assert_eq!(snapshot.output, "");
    assert_eq!(snapshot.screen, "hello");
    assert!(snapshot.application_cursor);
    assert!(snapshot.bracketed_paste);
}

#[cfg(unix)]
#[tokio::test]
async fn oversized_input_is_rejected_without_blocking_process_shutdown() {
    let host = TerminalHost::new(std::env::temp_dir());
    host.bind("test");
    let id = host
        .create(
            CreateTerminalRequest::new("test", "/bin/sh")
                .args(vec!["-c".into(), "read -r answer".into()]),
        )
        .unwrap();
    let terminal = host.get(&id).unwrap();
    assert!(terminal.write(&vec![b'x'; 1024 * 1024 + 1]).is_err());
    terminal.kill().unwrap();
    tokio::time::timeout(Duration::from_secs(5), terminal.wait())
        .await
        .unwrap()
        .unwrap();
}

#[test]
fn streaming_presentation_is_bounded_while_final_history_keeps_retained_output() {
    let mut output = Output::new(100_000);
    output.append(&vec![b'x'; 70_000]);

    let streaming = output.presentation_snapshot();
    assert_eq!(streaming.output.len(), 65_536);
    assert!(streaming.truncated);
    assert_eq!(output.snapshot().output.len(), 70_000);

    output.status = Some(TerminalExitStatus::new().exit_code(0));
    let completed = output.presentation_snapshot();
    assert_eq!(completed.output.len(), 70_000);
    assert!(!completed.truncated);
}

#[test]
fn closed_hosts_reject_late_terminal_creation() {
    let host = TerminalHost::new(std::env::temp_dir());
    host.bind("test");
    host.shutdown();
    let result = host.create(CreateTerminalRequest::new("test", "must-not-run"));
    assert_eq!(
        result.unwrap_err().to_string(),
        "ACP terminal session has closed"
    );
}
