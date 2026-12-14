//! Remembering always-allowed clients and reading the user's answer.

use super::*;

#[test]
fn always_allow_is_remembered_once_per_client() {
    let data = tempfile::tempdir().unwrap();
    let approvals = Approvals::new(data.path());
    assert!(!approvals.is_always_allowed("claude-code"));
    approvals.allow_always("claude-code").unwrap();
    approvals.allow_always("claude-code").unwrap();
    assert!(approvals.is_always_allowed("claude-code"));
    assert!(!approvals.is_always_allowed("other"));
    let text = fs::read_to_string(data.path().join(APPROVALS_FILE)).unwrap();
    assert_eq!(text.matches("claude-code").count(), 1);
}

#[test]
fn a_corrupt_file_allows_nobody() {
    let data = tempfile::tempdir().unwrap();
    fs::write(data.path().join(APPROVALS_FILE), "not json").unwrap();
    assert!(!Approvals::new(data.path()).is_always_allowed("claude-code"));
}

#[test]
fn cancel_and_unknown_answers_deny() {
    assert_eq!(Answer::from_choice(Some(ALLOW_ONCE)), Answer::Once);
    assert_eq!(Answer::from_choice(Some(ALLOW_ALWAYS)), Answer::Always);
    assert_eq!(Answer::from_choice(Some(DENY)), Answer::Deny);
    assert_eq!(Answer::from_choice(None), Answer::Deny);
    assert_eq!(Answer::from_choice(Some("yes")), Answer::Deny);
}

#[test]
fn question_names_the_client_and_cancels_to_deny() {
    let q = question("claude-code", "2.1");
    assert!(q.message.contains("claude-code 2.1"));
    assert_eq!(q.cancel_id, DENY);
    assert_eq!(q.choices.len(), 3);
}
