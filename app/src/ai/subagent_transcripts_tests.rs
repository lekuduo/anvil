use super::*;

#[test]
fn a_request_written_in_parts_is_counted_once() {
    let transcript = [
        r#"{"type":"user","timestamp":"2026-11-02T08:52:45.410Z","message":{"role":"user","content":"Run date"}}"#,
        r#"{"timestamp":"2026-11-02T08:52:48.112Z","message":{"id":"msg_1","model":"claude-opus-5-5","usage":{"input_tokens":2,"output_tokens":101,"cache_read_input_tokens":0,"cache_creation_input_tokens":14807}}}"#,
        r#"{"timestamp":"2026-11-02T08:52:48.300Z","message":{"id":"msg_1","model":"claude-opus-5-5","usage":{"input_tokens":2,"output_tokens":101,"cache_read_input_tokens":0,"cache_creation_input_tokens":14807}}}"#,
        r#"{"type":"assistant","effort":"medium","timestamp":"2026-11-02T08:53:10.763Z","message":{"id":"msg_2","model":"claude-opus-5-5","usage":{"input_tokens":2,"output_tokens":5,"cache_read_input_tokens":14807,"cache_creation_input_tokens":691}}}"#,
    ]
    .join("\n");
    let usage = parse(&transcript);
    assert_eq!(usage.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(usage.context_tokens, 2 + 14807 + 691);
    assert_eq!(usage.effort.as_deref(), Some("medium"));
    // Opus 5.5: $4 input, $20 output, $0.2 cache read, $8 cache write per million.
    let expected =
        (2. * 4. + 101. * 20. + 14807. * 8. + 2. * 4. + 5. * 20. + 14807. * 0.2 + 691. * 8.) / 1e6;
    assert!(
        (usage.cost - expected).abs() < 1e-9,
        "{} != {expected}",
        usage.cost
    );
    assert_eq!(usage.last_activity_ms, Some(1_793_609_590_763));
}

#[test]
fn lines_that_are_not_json_are_skipped() {
    let usage = parse("not json\n{\"timestamp\":\"bad\"}");
    assert_eq!(usage, TranscriptUsage::default());
}

#[test]
fn a_codex_record_gives_model_effort_context_and_steps() {
    let record = [
        r#"{"timestamp":"2026-11-02T10:12:07.183Z","type":"event_msg","payload":{"type":"task_started"}}"#,
        r#"{"timestamp":"2026-11-02T10:12:07.200Z","type":"turn_context","payload":{"model":"gpt-6.1-sol","effort":"high"}}"#,
        r#"{"timestamp":"2026-11-02T10:12:09.000Z","type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"c1","input":"const r = await tools.exec_command({cmd:\"sleep 20 && date\",yield_time_ms:30000})"}}"#,
        r#"{"timestamp":"2026-11-02T10:12:30.000Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c1","output":"ok"}}"#,
        r#"{"timestamp":"2026-11-02T10:12:31.000Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":13356},"model_context_window":258400}}}"#,
        r#"{"timestamp":"2026-11-02T10:12:35.998Z","type":"event_msg","payload":{"type":"task_complete"}}"#,
    ]
    .join("\n");
    let usage = parse_codex(&record);
    assert_eq!(usage.model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(usage.effort.as_deref(), Some("high"));
    assert_eq!(usage.context_tokens, 13356);
    assert_eq!(usage.context_window, Some(258400));
    assert!(usage.is_finished);
    assert_eq!(usage.started_at_ms, Some(1_793_614_327_183));
    assert_eq!(usage.finished_at_ms, Some(1_793_614_355_998));
    assert_eq!(usage.steps.len(), 1);
    assert_eq!(usage.steps[0].title, "sleep 20 && date");
    assert!(usage.steps[0].finished_at_ms.is_some());
    // gpt-6.1-sol: $2 input, $10 output, $0.1 cached input per million. One request of
    // 13356 input (13056 of it cached) and 42 output.
    let expected = (13356. * 2. + 42. * 10. + 13056. * 0.1) / 1e6;
    let cost = crate::ai::blocklist::inline_action::subagent_card::codex_request_cost(
        usage.model.as_deref(),
        usage.last_request,
        usage.total_output_tokens,
        usage.cached_input_tokens,
    );
    assert!((cost - expected).abs() < 1e-9, "{} != {expected}", cost);
}

#[test]
fn a_reused_codex_subagent_counts_only_its_latest_turn() {
    let turn = |start: &str, end: &str| {
        [
            format!(r#"{{"timestamp":"{start}","type":"event_msg","payload":{{"type":"task_started"}}}}"#),
            format!(r#"{{"timestamp":"{start}","type":"response_item","payload":{{"type":"custom_tool_call","name":"exec","call_id":"c-{start}","input":"exec_command({{cmd:\"date\"}})"}}}}"#),
            format!(r#"{{"timestamp":"{end}","type":"response_item","payload":{{"type":"custom_tool_call_output","call_id":"c-{start}"}}}}"#),
            format!(r#"{{"timestamp":"{end}","type":"event_msg","payload":{{"type":"token_count","info":{{"last_token_usage":{{"input_tokens":100,"cached_input_tokens":80,"output_tokens":10}}}}}}}}"#),
            format!(r#"{{"timestamp":"{end}","type":"event_msg","payload":{{"type":"task_complete"}}}}"#),
        ]
        .join("\n")
    };
    let record = [
        turn("2026-11-02T10:00:00.000Z", "2026-11-02T10:00:01.000Z"),
        turn("2026-11-02T10:05:00.000Z", "2026-11-02T10:05:01.000Z"),
    ]
    .join("\n");
    let usage = parse_codex(&record);
    assert_eq!(usage.steps.len(), 1);
    assert_eq!(usage.total_output_tokens, 10.);
    assert_eq!(usage.cached_input_tokens, 80.);
    assert!(usage.is_finished);
    assert_eq!(usage.started_at_ms, Some(1_793_613_900_000));
    assert_eq!(usage.finished_at_ms, Some(1_793_613_901_000));
}
