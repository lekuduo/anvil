use string_offset::StringRange;

use super::{display_text, preview};
use crate::ai::blocklist::block::secret_redaction::{DetectedSecretsInTextLocation, Secret};
use crate::terminal::model::secrets::SecretLevel;

#[test]
fn ordinary_messages_are_preserved() {
    for query in ["", "hello", "中文与 emoji 🦀", "first\r\nsecond\n", "\n\n"] {
        assert_eq!(preview(query), query);
    }
}

#[test]
fn multiline_messages_only_layout_the_first_eight_lines() {
    let query = "a line\n".repeat(100_000);
    assert_eq!(
        preview(&query),
        "a line\na line\na line\na line\na line\na line\na line\na line"
    );
}

#[test]
fn a_single_large_unicode_line_has_a_bounded_valid_preview() {
    let query = "中文🦀".repeat(100_000);
    let displayed = preview(&query);
    assert_eq!(displayed.chars().count(), 2_000);
    assert!(query.starts_with(displayed));
    assert_eq!(query.chars().count(), 300_000);
}

#[test]
fn exactly_two_thousand_characters_are_not_truncated() {
    let query = "🦀".repeat(2_000);
    assert_eq!(preview(&query), query);
}

#[test]
fn a_secret_crossing_the_preview_boundary_stays_hidden() {
    let key = "AKIAIOSFODNN7EXAMPLE";
    let query = format!("{} {key}", "x".repeat(1_990));
    let secrets = DetectedSecretsInTextLocation {
        detected_secrets: [(
            StringRange {
                byte_range: 1_991..query.len(),
                char_range: 1_991..query.len(),
            },
            Secret {
                secret: key.to_owned(),
                is_obfuscated: true,
                mouse_state: Default::default(),
                secret_level: SecretLevel::User,
            },
        )]
        .into(),
    };
    let displayed = display_text(preview(&query), Some(&secrets), true);
    assert!(!displayed.contains("AKIA"));
    assert_eq!(display_text(&query, Some(&secrets), false), query);
}
