use std::ops::Range;
use std::time::Duration;

pub(crate) fn group_elapsed(spans: impl Iterator<Item = Range<u64>>) -> Option<Duration> {
    let mut spans = spans;
    let first = spans.next()?;
    let span = spans.fold(first, |span, next| {
        span.start.min(next.start)..span.end.max(next.end)
    });
    Some(Duration::from_millis(span.end.saturating_sub(span.start)))
}

pub(crate) fn step_spans(steps: &[Range<u64>], start: u64) -> Vec<Range<u64>> {
    let mut result = Vec::with_capacity(steps.len());
    let mut previous_end = start;
    let mut index = 0;
    while index < steps.len() {
        let mut batch_end = steps[index].end;
        let mut next = index + 1;
        while next < steps.len() && steps[next].start < batch_end {
            batch_end = batch_end.max(steps[next].end);
            next += 1;
        }
        for (offset, step) in steps[index..next].iter().enumerate() {
            let step_start = if offset == 0 {
                previous_end.min(step.start).max(start)
            } else {
                step.start
            };
            result.push(step_start..step.end.max(step_start));
        }
        previous_end = previous_end.max(batch_end);
        index = next;
    }
    result
}

#[cfg(test)]
#[path = "subagent_timing_tests.rs"]
mod tests;
