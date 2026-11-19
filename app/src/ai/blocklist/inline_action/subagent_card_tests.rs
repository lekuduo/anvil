use std::time::Duration;

use serde_json::json;

use super::*;

#[test]
fn progress_is_read_from_a_subagent_calls_arguments() {
    let args = json!({
        "description": "List probe dir",
        "subagent_type": "general-purpose",
        "prompt": "Run ls",
        SUBAGENT_PROGRESS_KEY: {
            "started_at_ms": 1000,
            "steps": [{
                "tool": "Bash",
                "title": "ls -la",
                "status": "completed",
                "started_at_ms": 1200,
                "finished_at_ms": 2000
            }],
            "activity": "The directory is empty.",
            "summary": {
                "agentType": "general-purpose",
                "resolvedModel": "claude-opus-5-5",
                "totalDurationMs": 5700,
                "totalTokens": 16976,
                "totalToolUseCount": 1
            }
        }
    });
    let progress = SubagentProgress::from_args(&args).expect("no progress read");
    assert_eq!(progress.description.as_deref(), Some("List probe dir"));
    assert_eq!(progress.kind(), Some("general-purpose"));
    assert_eq!(progress.model(), Some("claude-opus-5-5"));
    assert_eq!(progress.steps.len(), 1);
    assert_eq!(
        progress.reported_duration(),
        Some(Duration::from_millis(5700))
    );
    assert_eq!(
        progress.elapsed(SubagentState::Succeeded),
        Some(Duration::from_millis(5700))
    );
}

#[test]
fn an_ordinary_calls_arguments_hold_no_progress() {
    assert!(SubagentProgress::from_args(&json!({ "command": "ls" })).is_none());
}

#[test]
fn a_stopped_subagent_without_a_summary_has_no_elapsed_time() {
    let progress = SubagentProgress {
        started_at_ms: 1000,
        ..Default::default()
    };
    assert_eq!(progress.elapsed(SubagentState::Interrupted), None);
    assert!(progress.elapsed(SubagentState::Running).is_some());
}

#[test]
fn a_completed_codex_run_ignores_later_transcript_activity() {
    let progress = SubagentProgress {
        started_at_ms: 1000,
        transcript_usage: Some(TranscriptUsage {
            started_at_ms: Some(2000),
            finished_at_ms: Some(27000),
            last_activity_ms: Some(90000),
            is_finished: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(
        progress.elapsed(SubagentState::Succeeded),
        Some(Duration::from_secs(25))
    );
}

#[test]
fn the_final_response_has_its_own_timeline_interval() {
    let progress = SubagentProgress {
        started_at_ms: 1849,
        finished_at_ms: Some(27396),
        steps: vec![
            SubagentStep {
                tool: "exec".to_owned(),
                title: "first command".to_owned(),
                status: "completed".to_owned(),
                started_at_ms: 9860,
                finished_at_ms: Some(10387),
            },
            SubagentStep {
                tool: "exec".to_owned(),
                title: "second command".to_owned(),
                status: "completed".to_owned(),
                started_at_ms: 15846,
                finished_at_ms: Some(15951),
            },
        ],
        ..Default::default()
    };
    let span = progress.time_span(SubagentState::Succeeded).unwrap();
    let steps = progress.timeline_steps(SubagentState::Succeeded, &span);
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[0].started_at_ms, 1849);
    assert_eq!(steps[1].started_at_ms, 10387);
    assert_eq!(steps[2].tool, "reply");
    assert_eq!(steps[2].started_at_ms, 15951);
    assert_eq!(steps[2].finished_at_ms, Some(27396));
    assert_eq!(progress.finished_step_count(), 2);
}

#[test]
fn thinking_after_a_tool_is_a_live_phase_until_the_next_step() {
    let progress = SubagentProgress {
        started_at_ms: 1000,
        steps: vec![SubagentStep {
            tool: "exec".to_owned(),
            title: "command".to_owned(),
            status: "completed".to_owned(),
            started_at_ms: 2000,
            finished_at_ms: Some(3000),
        }],
        ..Default::default()
    };
    let steps = progress.timeline_steps(SubagentState::Running, &(1000..5000));

    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].started_at_ms, 1000);
    assert_eq!(steps[1].tool, "think");
    assert_eq!(steps[1].started_at_ms, 3000);
    assert_eq!(steps[1].finished_at_ms, None);
    assert_eq!(progress.step_count(), 1);
}

#[test]
fn the_current_tool_is_the_latest_one_still_open() {
    let progress = SubagentProgress::from_args(&json!({
        SUBAGENT_PROGRESS_KEY: {
            "steps": [
                { "tool": "Grep", "title": "a", "status": "completed" },
                { "tool": "Read", "title": "b", "status": "in_progress" }
            ]
        }
    }))
    .unwrap();
    assert_eq!(progress.current_tool(), Some("Read"));
}

#[test]
fn time_left_is_judged_against_the_usual_run() {
    assert_eq!(
        time_left(Duration::from_secs(12), Duration::from_secs(30)),
        "~18s left"
    );
    assert_eq!(
        time_left(Duration::from_secs(40), Duration::from_secs(30)),
        "10s over"
    );
}

#[test]
fn durations_and_counts_read_at_a_glance() {
    assert_eq!(format_clock(Duration::from_secs(7)), "0:07");
    assert_eq!(format_clock(Duration::from_secs(185)), "3:05");
    assert_eq!(format_clock(Duration::from_secs(3720)), "1:02:00");
    assert_eq!(format_seconds(Duration::from_millis(800)), "0.8s");
    assert_eq!(format_seconds(Duration::from_secs(185)), "3m 05s");
    assert_eq!(format_count(950), "950");
    assert_eq!(format_count(16976), "17.0k");
    assert_eq!(format_count(2_400_000), "2.4M");
}

#[test]
fn the_summary_names_tool_uses_and_tokens() {
    let summary = SubagentSummary {
        total_tokens: Some(16976.),
        total_tool_use_count: Some(6.),
        ..Default::default()
    };
    assert_eq!(summary_line(&summary), "6 tools · 17.0k tok");
}

#[test]
fn times_stored_as_floats_are_read() {
    // Arguments are kept as protobuf values, whose only number type is a double.
    let progress = SubagentProgress::from_args(&json!({
        SUBAGENT_PROGRESS_KEY: {
            "started_at_ms": 1.7e12,
            "steps": [{
                "tool": "Read",
                "title": "a",
                "status": "completed",
                "started_at_ms": 1.7e12,
                "finished_at_ms": 1.7e12 + 800.,
            }, {
                "tool": "Grep",
                "title": "b",
                "status": "in_progress",
                "started_at_ms": 1.7e12,
                "finished_at_ms": null,
            }],
            "activity": "",
            "summary": { "totalDurationMs": 5700.0, "totalTokens": 16976.0 }
        }
    }))
    .expect("float times were not read");
    assert_eq!(progress.started_at_ms, 1_700_000_000_000);
    assert_eq!(progress.steps[0].finished_at_ms, Some(1_700_000_000_800));
    assert_eq!(progress.steps[1].finished_at_ms, None);
}
