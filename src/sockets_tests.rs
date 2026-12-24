//! Socket discovery: which bridge `ruvi-mcp connect` picks for a directory.

use std::os::unix::net::UnixListener;

use super::*;

fn bridge(dir: &Path, name: &str, root: &Path) -> (PathBuf, UnixListener) {
    let socket = dir.join(format!("{name}.sock"));
    let listener = UnixListener::bind(&socket).unwrap();
    write_info(
        &socket,
        &SocketInfo {
            root: root.to_path_buf(),
        },
    )
    .unwrap();
    (socket, listener)
}

#[test]
fn sockets_dir_is_owner_only() {
    let data = tempfile::tempdir().unwrap();
    let dir = sockets_dir(data.path()).unwrap();
    let mode = fs::metadata(dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, SOCKETS_DIR_MODE);
}

#[test]
fn only_bridges_whose_project_contains_cwd_are_candidates() {
    let data = tempfile::tempdir_in("/tmp").unwrap();
    let (mine, _a) = bridge(data.path(), "1", Path::new("/home/rue/ruvi"));
    let (_other, _b) = bridge(data.path(), "2", Path::new("/home/rue/other"));
    let found = candidates(data.path(), Path::new("/home/rue/ruvi/crates"));
    assert_eq!(found, vec![mine]);
}

#[test]
fn deepest_project_root_comes_first() {
    let data = tempfile::tempdir_in("/tmp").unwrap();
    let (outer, _a) = bridge(data.path(), "1", Path::new("/home/rue"));
    let (inner, _b) = bridge(data.path(), "2", Path::new("/home/rue/ruvi"));
    let found = candidates(data.path(), Path::new("/home/rue/ruvi"));
    assert_eq!(found, vec![inner, outer]);
}

#[test]
fn stale_sockets_are_removed_with_their_info() {
    let data = tempfile::tempdir_in("/tmp").unwrap();
    let (live, _listener) = bridge(data.path(), "1", Path::new("/p"));
    let (dead, listener) = bridge(data.path(), "2", Path::new("/p"));
    drop(listener);
    remove_stale(data.path());
    assert!(live.exists());
    assert!(!dead.exists() && !info_path(&dead).exists());
}

#[test]
fn sockets_dir_rejects_symlink_without_changing_target_permissions() {
    let data = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    fs::set_permissions(target.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let link = data.path().join(SOCKETS_DIR);
    std::os::unix::fs::symlink(target.path(), &link).unwrap();

    let err = sockets_dir(data.path()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    let target_mode = fs::metadata(target.path()).unwrap().permissions().mode() & 0o777;
    assert_eq!(target_mode, 0o755);
}

#[test]
fn write_info_is_owner_only_and_replaces_symlink_atomically() {
    let data = tempfile::tempdir().unwrap();
    let victim = data.path().join("victim.txt");
    fs::write(&victim, "keep").unwrap();
    let socket = data.path().join("1.sock");
    let info = info_path(&socket);
    std::os::unix::fs::symlink(&victim, &info).unwrap();

    write_info(
        &socket,
        &SocketInfo {
            root: PathBuf::from("/p"),
        },
    )
    .unwrap();

    let meta = fs::symlink_metadata(&info).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(meta.permissions().mode() & 0o777, PRIVATE_FILE_MODE);
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
}

#[test]
fn remove_stale_leaves_regular_files_and_symlinks_untouched() {
    let data = tempfile::tempdir().unwrap();
    let regular = data.path().join("fake.sock");
    let regular_info = info_path(&regular);
    fs::write(&regular, "not a socket").unwrap();
    fs::write(&regular_info, "{}").unwrap();

    let target = data.path().join("target.txt");
    fs::write(&target, "keep").unwrap();
    let link = data.path().join("link.sock");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    remove_stale(data.path());

    assert!(regular.exists());
    assert!(regular_info.exists());
    assert!(fs::symlink_metadata(&link).is_ok());
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
}

#[test]
fn new_socket_path_uses_compact_unique_names_with_expected_extensions() {
    let dir = Path::new("/tmp/ruvi/sockets");
    let first = new_socket_path(dir);
    let second = new_socket_path(dir);
    assert_ne!(first, second);
    assert_eq!(first.extension().and_then(|e| e.to_str()), Some("sock"));
    assert_eq!(
        info_path(&first).extension().and_then(|e| e.to_str()),
        Some("json")
    );
    let name = first.file_name().unwrap().to_str().unwrap();
    // Previous 19-digit nanosecond format was 24 bytes (`<19 digits>.sock`).
    assert!(
        name.len() < 20,
        "expected compact socket filename shorter than nanosecond format, got {name}"
    );
    assert_eq!(name.len(), COMPACT_ID_LEN + 1 + SOCKET_EXT.len());
}

#[test]
fn format_bind_error_explains_path_length_limit_and_xdg_workaround() {
    let long_socket = PathBuf::from(format!("/tmp/{}/abc12345.sock", "a".repeat(120)));
    let err = io::Error::new(
        io::ErrorKind::InvalidInput,
        "path must be shorter than SUN_LEN",
    );
    assert!(is_path_too_long(&long_socket, &err));
    let message = format_bind_error(&long_socket, &err);
    assert!(message.contains("$XDG_DATA_HOME"), "{message}");
    assert!(message.contains(":Mcp start"), "{message}");
    assert!(message.contains("`r`"), "{message}");

    let other_err = io::Error::new(io::ErrorKind::PermissionDenied, "permission denied");
    let short_socket = PathBuf::from("/tmp/abc12345.sock");
    assert!(!is_path_too_long(&short_socket, &other_err));
    let other_msg = format_bind_error(&short_socket, &other_err);
    assert!(other_msg.contains("permission denied"), "{other_msg}");
}
