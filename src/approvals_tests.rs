//! The connection question and how its answers are read.

use super::*;

#[test]
fn only_the_allow_choice_lets_a_client_in() {
    assert!(is_allowed(Some(ALLOW)));
    for other in [Some(DENY), Some("always"), Some("yes"), None] {
        assert!(!is_allowed(other), "{other:?}");
    }
}

#[test]
fn question_names_the_client_and_offers_allow_or_deny() {
    let q = question("claude-code", "2.1");
    assert!(q.message.starts_with("claude-code 2.1 wants to connect"));
    let ids: Vec<&str> = q.choices.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, [DENY, ALLOW]);
    assert_eq!(q.choices[0].shortcut, Some('d'));
    // Allowing has no letter of its own: only the user's approve key.
    assert_eq!(q.approve_id.as_deref(), Some(ALLOW));
    assert_eq!(q.choices[1].shortcut, None);
    assert_eq!(q.cancel_id.as_deref(), Some(DENY));
}

#[test]
fn question_strips_control_and_bidi_and_truncates_fields() {
    let evil_name = format!(
        "\x1b[31m\n\r\u{202E}claude\u{2066}-code\0{}",
        "x".repeat(100)
    );
    let evil_version = format!("1.0\n\u{200F}\x07{}", "9".repeat(100));
    let q = question(&evil_name, &evil_version);
    assert!(
        !q.message.chars().any(is_unsafe_display_char),
        "{:?}",
        q.message
    );
    let (label, _) = q.message.split_once(" wants to connect").unwrap();
    let (name, version) = label.split_once(' ').unwrap();
    assert_eq!(name.chars().count(), MAX_CLIENT_FIELD_CHARS);
    assert_eq!(version.chars().count(), MAX_CLIENT_FIELD_CHARS);

    let fallback = question("\n\x1b\u{202E}", "\t\n");
    assert!(fallback.message.starts_with("unknown-client wants"));
}
