//! Path resolution, buffer lookup and selection cutting.

use super::*;

fn pos(line: usize, col: usize) -> Position {
    Position { line, col }
}

fn state_with(cwd: &str, paths: &[&str]) -> EditorState {
    EditorState {
        cwd: PathBuf::from(cwd),
        mode: "normal".into(),
        active: 1,
        cursor: pos(0, 0),
        selection: None,
        buffers: paths
            .iter()
            .zip(1..)
            .map(|(p, id)| BufferInfo {
                buffer: id,
                path: Some(PathBuf::from(p)),
                filetype: None,
                version: 1,
                modified: false,
            })
            .collect(),
    }
}

#[test]
fn relative_paths_resolve_from_the_project_root() {
    let root = Path::new("/home/rue/ruvi");
    let data = Path::new("/home/rue/.local/share/ruvi/plugin-data/ruvi-mcp");
    assert_eq!(
        resolve(Some(root), data, "src/./main.rs").unwrap(),
        root.join("src/main.rs")
    );
    assert_eq!(
        resolve(Some(root), data, "/home/rue/ruvi/src/../lib.rs").unwrap(),
        root.join("lib.rs")
    );
    assert!(
        resolve(None, data, "src/main.rs").is_err(),
        "no root, no guessing"
    );
    assert_eq!(
        resolve(None, data, "/home/rue/other/file.rs").unwrap(),
        PathBuf::from("/home/rue/other/file.rs")
    );
}

#[test]
fn rejects_empty_paths_and_null_bytes() {
    let root = Path::new("/home/rue/ruvi");
    let data = Path::new("/home/rue/.local/share/ruvi/plugin-data/ruvi-mcp");
    assert!(resolve(Some(root), data, "").is_err());
    assert!(resolve(Some(root), data, "src/\0main.rs").is_err());
    assert!(resolve(None, data, "\0").is_err());
}

#[test]
fn rejects_parent_traversal_outside_absolute_and_prefix_collision_paths() {
    let root = Path::new("/home/rue/ruvi");
    let data = Path::new("/home/rue/.local/share/ruvi/plugin-data/ruvi-mcp");
    for bad in [
        "../outside.rs",
        "src/../../outside.rs",
        "/etc/passwd",
        "/etc/../tmp/x",
        "/home/rue/ruvi2/src/main.rs",
        "../ruvi2/src/main.rs",
    ] {
        assert!(
            resolve(Some(root), data, bad).is_err(),
            "must reject path outside root: {bad}"
        );
    }
}

#[test]
fn rejects_plugin_data_dir_even_without_root_or_when_nested_inside_root() {
    let root = Path::new("/home/rue");
    let data = Path::new("/home/rue/.local/share/ruvi/plugin-data/ruvi-mcp");
    for secret in [
        "/home/rue/.local/share/ruvi/plugin-data/ruvi-mcp",
        "/home/rue/.local/share/ruvi/plugin-data/ruvi-mcp/approved-clients.json",
        "/home/rue/.local/share/ruvi/plugin-data/ruvi-mcp/sockets/123.json",
    ] {
        assert!(
            resolve(Some(root), data, secret).is_err(),
            "must deny nested data_dir path: {secret}"
        );
        assert!(
            resolve(None, data, secret).is_err(),
            "must deny data_dir path when root is None: {secret}"
        );
    }
    assert!(
        resolve(
            Some(root),
            data,
            ".local/share/ruvi/plugin-data/ruvi-mcp/approved-clients.json"
        )
        .is_err()
    );
    // Sibling prefix collision outside data_dir is still allowed.
    assert!(
        resolve(
            Some(root),
            data,
            "/home/rue/.local/share/ruvi/plugin-data/ruvi-mcp-notes/a.md"
        )
        .is_ok()
    );
}

#[test]
fn rejects_live_dangling_and_looping_symlink_escapes() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("project");
    let outside = base.join("outside");
    let data = base.join("data");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::write(outside.join("secret.txt"), "secret").unwrap();
    fs::write(data.join("approved-clients.json"), "{}").unwrap();

    // Live symlink pointing outside root.
    std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("live_escape")).unwrap();
    assert!(resolve(Some(&root), &data, "live_escape").is_err());

    // Live symlink pointing into plugin data_dir.
    std::os::unix::fs::symlink(data.join("approved-clients.json"), root.join("data_escape"))
        .unwrap();
    assert!(resolve(Some(&root), &data, "data_escape").is_err());
    assert!(
        resolve(None, &data, root.join("data_escape").to_str().unwrap()).is_err(),
        "symlink into data_dir must be denied even when root is None"
    );

    // Dangling absolute symlink pointing outside root.
    std::os::unix::fs::symlink(outside.join("new_file.rs"), root.join("dangling_abs")).unwrap();
    assert!(resolve(Some(&root), &data, "dangling_abs").is_err());

    // Dangling relative symlink escaping root via ..
    std::os::unix::fs::symlink("../../outside/pwn.rs", root.join("src/dangling_rel")).unwrap();
    assert!(resolve(Some(&root), &data, "src/dangling_rel").is_err());

    // Symlink to outside directory followed by a non-existent child.
    std::os::unix::fs::symlink(&outside, root.join("dir_link")).unwrap();
    assert!(resolve(Some(&root), &data, "dir_link/future.rs").is_err());

    // Symlink loop.
    std::os::unix::fs::symlink(root.join("loop_b"), root.join("loop_a")).unwrap();
    std::os::unix::fs::symlink(root.join("loop_a"), root.join("loop_b")).unwrap();
    assert!(resolve(Some(&root), &data, "loop_a").is_err());

    // Legitimate in-root symlink (both existing and dangling target inside root).
    fs::write(root.join("src/real.rs"), "fn main() {}").unwrap();
    std::os::unix::fs::symlink("src/real.rs", root.join("in_root_live")).unwrap();
    assert_eq!(
        resolve(Some(&root), &data, "in_root_live").unwrap(),
        root.join("src/real.rs")
    );
    std::os::unix::fs::symlink("src/future.rs", root.join("in_root_dangling")).unwrap();
    assert_eq!(
        resolve(Some(&root), &data, "in_root_dangling").unwrap(),
        root.join("src/future.rs")
    );
}

#[test]
fn buffers_are_found_by_absolute_or_cwd_relative_path() {
    let state = state_with("/p", &["src/a.rs", "/p/b.rs"]);
    assert_eq!(
        find(&state, Path::new("/p/src/a.rs")).map(|b| b.buffer),
        Some(1)
    );
    assert_eq!(
        find(&state, Path::new("/p/b.rs")).map(|b| b.buffer),
        Some(2)
    );
    assert!(find(&state, Path::new("/p/c.rs")).is_none());
}

#[test]
fn charwise_selection_includes_its_last_character() {
    let text = "hello world\nsecond line\nthird";
    assert_eq!(
        selected_text("visual", pos(0, 6), pos(0, 10), "hello world\n").unwrap(),
        "world"
    );
    assert_eq!(
        selected_text("visual", pos(0, 6), pos(1, 5), text).unwrap(),
        "world\nsecond"
    );
}

#[test]
fn charwise_selection_on_a_line_end_takes_the_line_break() {
    assert_eq!(
        selected_text("visual", pos(0, 3), pos(0, 5), "abcde\nx").unwrap(),
        "de\n"
    );
}

#[test]
fn linewise_selection_is_the_whole_lines() {
    let text = "one\ntwo\n";
    assert_eq!(
        selected_text("visual-line", pos(0, 0), pos(1, 3), text).unwrap(),
        text
    );
}

#[test]
fn blockwise_selection_cuts_the_same_columns_on_every_line() {
    let text = "abcdef\nab\nabcdef";
    assert_eq!(
        selected_text("visual-block", pos(0, 4), pos(2, 1), text).unwrap(),
        "bcde\nb\nbcde"
    );
}

#[test]
fn columns_count_characters_not_bytes() {
    assert_eq!(
        selected_text("visual", pos(0, 1), pos(0, 2), "çãé").unwrap(),
        "ãé"
    );
}

#[test]
fn no_selection_text_outside_visual_modes() {
    assert_eq!(selected_text("normal", pos(0, 0), pos(0, 0), "x"), None);
}
