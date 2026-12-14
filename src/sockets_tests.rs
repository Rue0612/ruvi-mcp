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
    let data = tempfile::tempdir().unwrap();
    let (mine, _a) = bridge(data.path(), "1", Path::new("/home/rue/ruvi"));
    let (_other, _b) = bridge(data.path(), "2", Path::new("/home/rue/other"));
    let found = candidates(data.path(), Path::new("/home/rue/ruvi/crates"));
    assert_eq!(found, vec![mine]);
}

#[test]
fn deepest_project_root_comes_first() {
    let data = tempfile::tempdir().unwrap();
    let (outer, _a) = bridge(data.path(), "1", Path::new("/home/rue"));
    let (inner, _b) = bridge(data.path(), "2", Path::new("/home/rue/ruvi"));
    let found = candidates(data.path(), Path::new("/home/rue/ruvi"));
    assert_eq!(found, vec![inner, outer]);
}

#[test]
fn stale_sockets_are_removed_with_their_info() {
    let data = tempfile::tempdir().unwrap();
    let (live, _listener) = bridge(data.path(), "1", Path::new("/p"));
    let (dead, listener) = bridge(data.path(), "2", Path::new("/p"));
    drop(listener);
    remove_stale(data.path());
    assert!(live.exists());
    assert!(!dead.exists() && !info_path(&dead).exists());
}
