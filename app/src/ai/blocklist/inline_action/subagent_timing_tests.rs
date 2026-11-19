use super::*;

#[test]
fn staggered_agents_include_the_gap_between_their_start_times() {
    assert_eq!(
        group_elapsed([1000..26000, 14000..60000, 45000..161230].into_iter()),
        Some(Duration::from_millis(160230))
    );
}

#[test]
fn parallel_agents_are_not_added_together() {
    assert_eq!(
        group_elapsed([1000..71000, 1000..43000, 1000..47000].into_iter()),
        Some(Duration::from_secs(70))
    );
}

#[test]
fn missing_timestamps_do_not_claim_zero_elapsed_time() {
    assert_eq!(group_elapsed(std::iter::empty()), None);
}

#[test]
fn serial_steps_include_the_thinking_before_the_tool_call() {
    assert_eq!(
        step_spans(&[9860..10387, 15846..15951], 1849),
        vec![1849..10387, 10387..15951]
    );
}

#[test]
fn parallel_preparation_is_counted_once_before_the_first_call() {
    assert_eq!(
        step_spans(&[2000..5000, 3000..6000, 8000..9000], 1000),
        vec![1000..5000, 3000..6000, 6000..9000]
    );
}

#[test]
fn chained_overlaps_belong_to_the_same_parallel_batch() {
    assert_eq!(
        step_spans(&[2000..5000, 4000..7000, 6000..8000, 9000..10000], 1000),
        vec![1000..5000, 4000..7000, 6000..8000, 8000..10000]
    );
}
