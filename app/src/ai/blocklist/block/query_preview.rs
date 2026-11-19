use std::ops::Range;

use super::secret_redaction::{
    DetectedSecretsInTextLocation, SECRET_REDACTION_REPLACEMENT_CHARACTER,
};

const PREVIEW_LINES: usize = 8;
const PREVIEW_CHARS: usize = 2_000;

/// Bounds both multiline prompts and a single very long line before text layout.
pub(super) fn preview(query: &str) -> &str {
    let mut lines = 1;
    for (characters, (offset, character)) in query.char_indices().enumerate() {
        if characters == PREVIEW_CHARS || (character == '\n' && lines == PREVIEW_LINES) {
            return &query[..offset];
        }
        if character == '\n' {
            lines += 1;
        }
    }
    query
}

/// Keeps obscured secrets hidden even when a preview ends partway through one.
pub(super) fn display_text(
    text: &str,
    secrets: Option<&DetectedSecretsInTextLocation>,
    should_hide: bool,
) -> String {
    if !should_hide {
        return text.to_owned();
    }
    let mut ranges: Vec<Range<usize>> = secrets
        .into_iter()
        .flat_map(|secrets| &secrets.detected_secrets)
        .filter(|(_, secret)| secret.is_obfuscated)
        .filter_map(|(range, _)| {
            let start = range.byte_range.start;
            let end = range.byte_range.end.min(text.len());
            (start < end).then_some(start..end)
        })
        .collect();
    ranges.sort_by_key(|range| range.start);

    let mut result = String::with_capacity(text.len());
    let mut offset = 0;
    for range in ranges {
        let start = range.start.max(offset);
        if start >= range.end {
            continue;
        }
        result.push_str(&text[offset..start]);
        result.push_str(
            &SECRET_REDACTION_REPLACEMENT_CHARACTER.repeat(text[start..range.end].chars().count()),
        );
        offset = range.end;
    }
    result.push_str(&text[offset..]);
    result
}

#[cfg(test)]
#[path = "query_preview_tests.rs"]
mod tests;
