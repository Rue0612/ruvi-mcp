//! Remembering always-allowed clients and reading the user's answer.

use std::os::unix::fs::PermissionsExt;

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
fn allow_always_writes_owner_only_and_replaces_symlink_atomically() {
    let data = tempfile::tempdir().unwrap();
    let victim = data.path().join("victim.txt");
    fs::write(&victim, "keep").unwrap();
    let file = data.path().join(APPROVALS_FILE);
    std::os::unix::fs::symlink(&victim, &file).unwrap();

    Approvals::new(data.path())
        .allow_always("claude-code")
        .unwrap();

    let meta = fs::symlink_metadata(&file).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(
        meta.permissions().mode() & 0o777,
        sockets::PRIVATE_FILE_MODE
    );
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
}

#[test]
fn cache_serves_unchanged_file_and_reloads_on_edit_or_removal() {
    let data = tempfile::tempdir().unwrap();
    let approvals = Approvals::new(data.path());
    let shared = approvals.clone();
    approvals.allow_always("claude-code").unwrap();
    let path = data.path().join(APPROVALS_FILE);

    // Unreadable file with unchanged metadata still hits the cache.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let hit = shared.is_always_allowed("claude-code");
    fs::set_permissions(
        &path,
        fs::Permissions::from_mode(sockets::PRIVATE_FILE_MODE),
    )
    .unwrap();
    assert!(hit, "unchanged file metadata must be served from cache");

    // External modification changes length/mtime and refreshes the cache.
    fs::write(&path, r#"{"clients":["claude-code","second-agent"]}"#).unwrap();
    assert!(shared.is_always_allowed("second-agent"));

    // Deleting the file clears the cache and denies previously allowed names.
    fs::remove_file(&path).unwrap();
    assert!(!shared.is_always_allowed("claude-code"));
    assert!(shared.lock_cache().is_none());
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

#[test]
fn question_strips_control_and_bidi_and_truncates_fields() {
    let evil_name = format!(
        "\x1b[31m\n\r\u{202E}claude\u{2066}-code\0{}",
        "x".repeat(100)
    );
    let evil_ver = format!("1.0\n\u{200F}\x07{}", "9".repeat(100));
    let q = question(&evil_name, &evil_ver);

    for text in
        std::iter::once(q.message.as_str()).chain(q.choices.iter().map(|c| c.label.as_str()))
    {
        assert!(
            !text.chars().any(is_unsafe_display_char),
            "unsanitized: {text:?}"
        );
    }

    let always_label = &q.choices[1].label;
    let shown_name = always_label.strip_prefix("Always allow ").unwrap();
    assert_eq!(shown_name.chars().count(), MAX_CLIENT_FIELD_CHARS);

    let fallback = question("\n\x1b\u{202E}", "\t\n");
    assert!(fallback.message.starts_with("unknown-client wants"));
    assert_eq!(fallback.choices[1].label, "Always allow unknown-client");
}
