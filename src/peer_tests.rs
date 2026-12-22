//! Peer credential verification and executable identity resolution tests.

use std::os::unix::net::UnixListener;

use super::*;

#[test]
fn resolve_exe_hashes_valid_absolute_symlink_target() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().canonicalize().unwrap().join("agent-bin");
    let contents = b"#!/bin/sh\necho fake-agent\n";
    fs::write(&bin, contents).unwrap();
    let link = tmp.path().join("exe");
    std::os::unix::fs::symlink(&bin, &link).unwrap();

    let identity = resolve_exe_from_link(&link, MAX_EXE_HASH_BYTES).unwrap();
    assert_eq!(identity.exe_path, bin.to_str().unwrap());
    assert_eq!(identity.exe_sha256, sha256::digest_hex(contents));
}

#[test]
fn resolve_exe_rejects_deleted_suffix_missing_relative_and_oversized() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();

    // Target ending with " (deleted)" is rejected even if a file with that name exists.
    let deleted_bin = base.join("agent (deleted)");
    fs::write(&deleted_bin, b"stale").unwrap();
    let deleted_link = base.join("deleted_exe");
    std::os::unix::fs::symlink(&deleted_bin, &deleted_link).unwrap();
    assert!(resolve_exe_from_link(&deleted_link, MAX_EXE_HASH_BYTES).is_none());

    // Dangling symlink (unreadable / vanished binary) returns None.
    let dangling = base.join("dangling_exe");
    std::os::unix::fs::symlink(base.join("missing"), &dangling).unwrap();
    assert!(resolve_exe_from_link(&dangling, MAX_EXE_HASH_BYTES).is_none());

    // Relative symlink target is rejected.
    let bin = base.join("real_bin");
    fs::write(&bin, b"binary-bytes").unwrap();
    let relative = base.join("rel_exe");
    std::os::unix::fs::symlink("real_bin", &relative).unwrap();
    assert!(resolve_exe_from_link(&relative, MAX_EXE_HASH_BYTES).is_none());

    // Directory target is rejected.
    let dir_link = base.join("dir_exe");
    std::os::unix::fs::symlink(&base, &dir_link).unwrap();
    assert!(resolve_exe_from_link(&dir_link, MAX_EXE_HASH_BYTES).is_none());

    // Oversized binary returns None.
    let abs_link = base.join("small_cap_exe");
    std::os::unix::fs::symlink(&bin, &abs_link).unwrap();
    assert!(resolve_exe_from_link(&abs_link, 4).is_none());
}

#[test]
fn verify_peer_accepts_same_uid_and_on_linux_rejects_mismatch() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let sock_path = tmp.path().join("peer.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    let expected_uid = fs::metadata(&sock_path).unwrap().uid();
    let client = UnixStream::connect(&sock_path).unwrap();
    let (server, _) = listener.accept().unwrap();

    let creds = verify_peer(&server, expected_uid).unwrap();
    #[cfg(target_os = "linux")]
    {
        assert_eq!(creds.uid, Some(expected_uid));
        assert_eq!(creds.pid, Some(std::process::id()));
        let identity = resolve_identity(creds).expect("current process exe must resolve on Linux");
        assert!(sha256::is_valid_hex_digest(&identity.exe_sha256));

        let err = verify_peer(&server, expected_uid.wrapping_add(1)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }
    #[cfg(not(target_os = "linux"))]
    {
        assert_eq!(
            creds,
            PeerCredentials {
                uid: None,
                pid: None
            }
        );
        assert!(resolve_identity(creds).is_none());
    }
    drop(client);
}
