//! Schema v2 always-allowed bindings, v1 invalidation, caching, and UI prompt sanitization.

use std::os::unix::fs::PermissionsExt;

use super::*;

fn sample_identity(path: &str, bytes: &[u8]) -> PeerIdentity {
    PeerIdentity {
        exe_path: path.to_owned(),
        exe_sha256: sha256::digest_hex(bytes),
    }
}

#[test]
fn always_allow_v2_binds_name_exe_path_and_sha256() {
    let data = tempfile::tempdir().unwrap();
    let approvals = Approvals::new(data.path());
    let id_a = sample_identity("/usr/bin/agent-a", b"binary-v1");
    let id_diff_hash = sample_identity("/usr/bin/agent-a", b"binary-v2");
    let id_diff_path = sample_identity("/tmp/evil/agent-a", b"binary-v1");

    assert!(!approvals.is_always_allowed("claude-code", &id_a));
    approvals.allow_always("claude-code", &id_a).unwrap();
    approvals.allow_always("claude-code", &id_a).unwrap();

    assert!(approvals.is_always_allowed("claude-code", &id_a));
    assert!(
        !approvals.is_always_allowed("other", &id_a),
        "different client_name must not match"
    );
    assert!(
        !approvals.is_always_allowed("claude-code", &id_diff_hash),
        "same name + path with modified binary hash must not match"
    );
    assert!(
        !approvals.is_always_allowed("claude-code", &id_diff_path),
        "same name + hash at different exe path must not match"
    );

    let text = fs::read_to_string(data.path().join(APPROVALS_FILE)).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["version"], APPROVALS_SCHEMA_VERSION);
    assert_eq!(parsed["clients"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["clients"][0]["client_name"], "claude-code");
    assert_eq!(parsed["clients"][0]["peer_exe_path"], id_a.exe_path);
    assert_eq!(parsed["clients"][0]["peer_exe_sha256"], id_a.exe_sha256);
}

#[test]
fn v1_name_only_file_is_invalidated_and_migrated_cleanly_on_save() {
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join(APPROVALS_FILE);
    fs::write(&path, r#"{"clients":["claude-code"]}"#).unwrap();

    let approvals = Approvals::new(data.path());
    let id = sample_identity("/usr/bin/claude-relay", b"relay-bytes");
    assert!(
        !approvals.is_always_allowed("claude-code", &id),
        "legacy v1 name-only entries must be invalidated"
    );

    approvals.allow_always("claude-code", &id).unwrap();
    assert!(approvals.is_always_allowed("claude-code", &id));

    let meta = fs::symlink_metadata(&path).unwrap();
    assert_eq!(
        meta.permissions().mode() & 0o777,
        sockets::PRIVATE_FILE_MODE
    );
    let parsed: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(parsed["version"], APPROVALS_SCHEMA_VERSION);
}

#[test]
fn allow_always_writes_owner_only_and_replaces_symlink_atomically() {
    let data = tempfile::tempdir().unwrap();
    let victim = data.path().join("victim.txt");
    fs::write(&victim, "keep").unwrap();
    let file = data.path().join(APPROVALS_FILE);
    std::os::unix::fs::symlink(&victim, &file).unwrap();

    let id = sample_identity("/usr/bin/agent", b"ok");
    Approvals::new(data.path())
        .allow_always("claude-code", &id)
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
    let id1 = sample_identity("/usr/bin/agent-1", b"one");
    let id2 = sample_identity("/usr/bin/agent-2", b"two");
    approvals.allow_always("claude-code", &id1).unwrap();
    let path = data.path().join(APPROVALS_FILE);

    // Unreadable file with unchanged metadata still hits the in-memory cache.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let hit = shared.is_always_allowed("claude-code", &id1);
    fs::set_permissions(
        &path,
        fs::Permissions::from_mode(sockets::PRIVATE_FILE_MODE),
    )
    .unwrap();
    assert!(hit, "unchanged file metadata must be served from cache");

    // External modification changes length/mtime and refreshes the cache.
    let updated = serde_json::json!({
        "version": 2,
        "clients": [
            {
                "client_name": "claude-code",
                "peer_exe_path": id1.exe_path,
                "peer_exe_sha256": id1.exe_sha256
            },
            {
                "client_name": "second-agent",
                "peer_exe_path": id2.exe_path,
                "peer_exe_sha256": id2.exe_sha256
            }
        ]
    });
    fs::write(&path, serde_json::to_vec(&updated).unwrap()).unwrap();
    assert!(shared.is_always_allowed("second-agent", &id2));

    // Deleting the file clears the cache and denies previously allowed clients.
    fs::remove_file(&path).unwrap();
    assert!(!shared.is_always_allowed("claude-code", &id1));
    assert!(shared.lock_cache().is_none());
}

#[test]
fn corrupt_or_wrong_version_file_allows_nobody() {
    let data = tempfile::tempdir().unwrap();
    let id = sample_identity("/usr/bin/agent", b"x");
    let path = data.path().join(APPROVALS_FILE);

    fs::write(&path, "not json").unwrap();
    assert!(!Approvals::new(data.path()).is_always_allowed("claude-code", &id));

    let wrong_version = serde_json::json!({
        "version": 99,
        "clients": [{
            "client_name": "claude-code",
            "peer_exe_path": id.exe_path,
            "peer_exe_sha256": id.exe_sha256
        }]
    });
    fs::write(&path, serde_json::to_vec(&wrong_version).unwrap()).unwrap();
    assert!(!Approvals::new(data.path()).is_always_allowed("claude-code", &id));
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
fn question_offers_always_only_when_peer_identity_is_verified() {
    let id = sample_identity("/usr/bin/agent", b"ok");
    let verified = question("claude-code", "2.1", Some(&id));
    assert!(verified.message.contains("claude-code 2.1"));
    assert_eq!(verified.cancel_id, DENY);
    assert_eq!(verified.choices.len(), 3);
    assert!(verified.choices.iter().any(|c| c.id == ALLOW_ALWAYS));

    let unverified = question("claude-code", "2.1", None);
    assert!(unverified.message.contains("claude-code 2.1"));
    assert_eq!(unverified.cancel_id, DENY);
    assert_eq!(unverified.choices.len(), 2);
    assert!(
        !unverified.choices.iter().any(|c| c.id == ALLOW_ALWAYS),
        "unverified peer must not be offered Always allow"
    );
}

#[test]
fn question_strips_control_and_bidi_and_truncates_fields() {
    let id = sample_identity("/usr/bin/agent", b"ok");
    let evil_name = format!(
        "\x1b[31m\n\r\u{202E}claude\u{2066}-code\0{}",
        "x".repeat(100)
    );
    let evil_ver = format!("1.0\n\u{200F}\x07{}", "9".repeat(100));
    let q = question(&evil_name, &evil_ver, Some(&id));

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

    let fallback = question("\n\x1b\u{202E}", "\t\n", Some(&id));
    assert!(fallback.message.starts_with("unknown-client wants"));
    assert_eq!(fallback.choices[1].label, "Always allow unknown-client");
}
