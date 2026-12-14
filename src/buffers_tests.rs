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
    assert_eq!(
        resolve(Some(root), "src/./main.rs").unwrap(),
        root.join("src/main.rs")
    );
    assert_eq!(
        resolve(Some(root), "/etc/../tmp/x").unwrap(),
        PathBuf::from("/tmp/x")
    );
    assert!(
        resolve(None, "src/main.rs").is_err(),
        "no root, no guessing"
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
