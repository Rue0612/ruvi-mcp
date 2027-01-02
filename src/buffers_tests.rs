//! Path resolution, buffer lookup and selection cutting.

use ruvi_plugin_sdk::protocol::BufferRef;

use super::*;

fn pos(line: usize, col: usize) -> Position {
    Position { line, col }
}

fn state_with(cwd: &str, paths: &[&str]) -> EditorStateResult {
    EditorStateResult {
        cwd: PathBuf::from(cwd),
        mode: "normal".into(),
        active: BufferRef(1),
        cursor: pos(0, 0),
        selection: None,
        buffers: paths
            .iter()
            .zip(1..)
            .map(|(p, id)| BufferInfo {
                buffer: BufferRef(id),
                path: Some(PathBuf::from(p)),
                filetype: None,
                version: 1,
                modified: false,
            })
            .collect(),
    }
}

fn temp_base() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    (tmp, base)
}

fn resolve(root: Option<&Path>, data_dir: &Path, raw: &str) -> Result<PathBuf, String> {
    validate_raw_path(raw)?;
    let resolved_root = root.map(resolve_components).transpose()?;
    let resolved_data_dir = (!data_dir.as_os_str().is_empty())
        .then(|| resolve_components(data_dir))
        .transpose()?;
    resolve_pre_resolved(resolved_root.as_deref(), resolved_data_dir.as_deref(), raw)
}

fn find<'a>(state: &'a EditorStateResult, path: &Path) -> Option<&'a BufferInfo> {
    let wanted = canonical(path);
    find_resolved(state, &wanted, None)
}

#[test]
fn relative_paths_resolve_from_the_project_root() {
    let (_tmp, base) = temp_base();
    let root = base.join("rue/ruvi");
    let data = base.join("rue/.local/share/ruvi/plugin-data/ruvi-mcp");
    let inside_abs = root.join("src/../lib.rs");
    let other_abs = base.join("rue/other/file.rs");
    assert_eq!(
        resolve(Some(&root), &data, "src/./main.rs").unwrap(),
        root.join("src/main.rs")
    );
    assert_eq!(
        resolve(Some(&root), &data, inside_abs.to_str().unwrap()).unwrap(),
        root.join("lib.rs")
    );
    assert!(
        resolve(None, &data, "src/main.rs").is_err(),
        "no root, no guessing"
    );
    assert!(
        resolve(None, &data, other_abs.to_str().unwrap()).is_err(),
        "no root, no arbitrary absolute path"
    );
}

#[test]
fn resolves_through_symlinked_ancestor_directories() {
    let (_tmp, base) = temp_base();
    let real = base.join("real");
    fs::create_dir_all(&real).unwrap();
    let alias = base.join("alias");
    // Relative symlink mirrors macOS /tmp -> private/tmp and /var -> private/var.
    std::os::unix::fs::symlink("real", &alias).unwrap();

    let root = alias.join("project");
    let data = alias.join("data");
    assert_eq!(
        resolve(Some(&root), &data, "src/./main.rs").unwrap(),
        real.join("project/src/main.rs")
    );
    let err = resolve(Some(&root), &data, "../outside.rs").unwrap_err();
    assert!(err.contains("outside the project root"), "{err}");
}

#[test]
fn rejects_empty_paths_and_null_bytes() {
    let (_tmp, base) = temp_base();
    let root = base.join("rue/ruvi");
    let data = base.join("rue/.local/share/ruvi/plugin-data/ruvi-mcp");
    assert!(resolve(Some(&root), &data, "").is_err());
    assert!(resolve(Some(&root), &data, "src/\0main.rs").is_err());
    assert!(resolve(None, &data, "\0").is_err());
}

#[test]
fn rejects_parent_traversal_outside_absolute_and_prefix_collision_paths() {
    let (_tmp, base) = temp_base();
    let root = base.join("rue/ruvi");
    let data = base.join("rue/.local/share/ruvi/plugin-data/ruvi-mcp");
    let sibling = base.join("rue/ruvi2/src/main.rs");
    for bad in [
        "../outside.rs",
        "src/../../outside.rs",
        "/etc/passwd",
        "/etc/../tmp/x",
        sibling.to_str().unwrap(),
        "../ruvi2/src/main.rs",
    ] {
        let err = resolve(Some(&root), &data, bad).unwrap_err();
        assert!(
            err.contains("outside the project root"),
            "must reject path outside root ({bad}): {err}"
        );
    }
}

#[test]
fn rejects_plugin_data_dir_even_without_root_or_when_nested_inside_root() {
    let (_tmp, base) = temp_base();
    let root = base.join("rue");
    let data = root.join(".local/share/ruvi/plugin-data/ruvi-mcp");
    let approvals = data.join("approved-clients.json");
    let socket_info = data.join("sockets/123.json");
    for secret in [
        data.to_str().unwrap(),
        approvals.to_str().unwrap(),
        socket_info.to_str().unwrap(),
    ] {
        let err = resolve(Some(&root), &data, secret).unwrap_err();
        assert!(
            err.contains("plugin data directory"),
            "must deny nested data_dir path ({secret}): {err}"
        );
        let err = resolve(None, &data, secret).unwrap_err();
        assert!(
            err.contains("no project root"),
            "must deny path when root is None ({secret}): {err}"
        );
    }
    let err = resolve(
        Some(&root),
        &data,
        ".local/share/ruvi/plugin-data/ruvi-mcp/approved-clients.json",
    )
    .unwrap_err();
    assert!(err.contains("plugin data directory"), "{err}");
    // Sibling prefix collision outside data_dir is still allowed.
    let sibling = root.join(".local/share/ruvi/plugin-data/ruvi-mcp-notes/a.md");
    assert_eq!(
        resolve(Some(&root), &data, sibling.to_str().unwrap()).unwrap(),
        sibling
    );
}

#[test]
fn rejects_git_and_secret_env_files_but_allows_env_templates() {
    let (_tmp, base) = temp_base();
    let root = base.join("project");
    let data = base.join("data");
    for blocked in [
        ".git/config",
        ".GIT/HEAD",
        "sub/.git/config",
        ".env",
        ".env.local",
        "sub/.env.production",
        ".envrc",
        ".envrc.private",
    ] {
        let err = resolve(Some(&root), &data, blocked).unwrap_err();
        assert!(
            err.contains(".git") || err.contains("secret environment file"),
            "must reject {blocked}: {err}"
        );
    }
    for allowed in [".env.example", ".env.sample", ".env.template", "src/env.rs"] {
        assert_eq!(
            resolve(Some(&root), &data, allowed).unwrap(),
            root.join(allowed),
            "must allow {allowed}"
        );
    }
}

#[test]
fn rejects_live_dangling_and_looping_symlink_escapes() {
    let (_tmp, base) = temp_base();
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
        Some(BufferRef(1))
    );
    assert_eq!(
        find(&state, Path::new("/p/b.rs")).map(|b| b.buffer),
        Some(BufferRef(2))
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

fn count_symlink_metadata<T>(f: impl FnOnce() -> T) -> (T, usize) {
    SYMLINK_METADATA_CALLS.with(|calls| calls.set(0));
    let out = f();
    let count = SYMLINK_METADATA_CALLS.with(Cell::get);
    (out, count)
}

#[test]
fn find_resolved_reuses_known_root_for_symlinked_cwd_and_relative_buffers() {
    let (_tmp, base) = temp_base();
    let real_root = base.join("real/project");
    fs::create_dir_all(real_root.join("src")).unwrap();
    fs::write(real_root.join("src/a.rs"), "fn a() {}").unwrap();
    let alias = base.join("alias");
    std::os::unix::fs::symlink("real", &alias).unwrap();
    let symlinked_root = alias.join("project");
    let data = base.join("data");

    let resolved_root = resolve_components(&symlinked_root).unwrap();
    let resolved_data = resolve_components(&data).unwrap();
    assert_eq!(resolved_root, real_root);

    let state = state_with(
        symlinked_root.to_str().unwrap(),
        &["src/other.rs", "src/./a.rs"],
    );
    let wanted =
        resolve_pre_resolved(Some(&resolved_root), Some(&resolved_data), "src/a.rs").unwrap();
    let (found, calls) = count_symlink_metadata(|| {
        find_resolved(&state, &wanted, Some((&symlinked_root, &resolved_root)))
    });
    assert_eq!(found.map(|b| b.buffer), Some(BufferRef(2)));
    assert_eq!(
        calls, 0,
        "Pass 1 hit with matching known_root must do 0 stats"
    );

    // When state.cwd is a symlinked subdirectory different from session.root,
    // cwd is resolved once and relative buffers still hit Pass 1.
    let sub_cwd = symlinked_root.join("src");
    let sub_state = state_with(sub_cwd.to_str().unwrap(), &["a.rs"]);
    let cwd_depth = sub_cwd
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count();
    let (found, calls) = count_symlink_metadata(|| {
        find_resolved(&sub_state, &wanted, Some((&symlinked_root, &resolved_root)))
    });
    assert_eq!(found.map(|b| b.buffer), Some(BufferRef(1)));
    // Resolving `alias` -> `real` adds 1 hop over raw component depth.
    assert!(
        calls <= cwd_depth + 2,
        "expected O(D_cwd) stats, got {calls} (cwd_depth={cwd_depth})"
    );
}

#[test]
fn find_resolved_falls_back_to_pass_2_for_in_tree_symlinked_buffers() {
    let (_tmp, base) = temp_base();
    let root = base.join("project");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/real.rs"), "fn main() {}").unwrap();
    std::os::unix::fs::symlink("src/real.rs", root.join("alias.rs")).unwrap();

    let state = state_with(root.to_str().unwrap(), &["src/other.rs", "alias.rs"]);
    let wanted = root.join("src/real.rs");
    let found = find_resolved(&state, &wanted, Some((&root, &root)));
    assert_eq!(found.map(|b| b.buffer), Some(BufferRef(2)));
}

#[test]
fn find_resolved_handles_non_existent_target_paths() {
    let (_tmp, base) = temp_base();
    let root = base.join("project");
    fs::create_dir_all(root.join("src")).unwrap();

    let state = state_with(root.to_str().unwrap(), &["src/unsaved.rs"]);
    let unsaved = root.join("src/unsaved.rs");
    let (found, calls) =
        count_symlink_metadata(|| find_resolved(&state, &unsaved, Some((&root, &root))));
    assert_eq!(found.map(|b| b.buffer), Some(BufferRef(1)));
    assert_eq!(calls, 0, "unsaved buffer hit must succeed in Pass 1");

    let missing = root.join("src/does_not_exist.rs");
    assert!(find_resolved(&state, &missing, Some((&root, &root))).is_none());
}

#[test]
fn resolve_pre_resolved_still_rejects_newly_created_symlink_escapes_live() {
    let (_tmp, base) = temp_base();
    let root = base.join("project");
    let outside = base.join("outside");
    let data = base.join("data");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::write(outside.join("secret.txt"), "secret").unwrap();

    let resolved_root = resolve_components(&root).unwrap();
    let resolved_data = resolve_components(&data).unwrap();

    // Target is allowed before a symlink is planted.
    assert_eq!(
        resolve_pre_resolved(Some(&resolved_root), Some(&resolved_data), "escape.txt").unwrap(),
        root.join("escape.txt")
    );

    // Planting a symlink after pre-resolution must be rejected immediately.
    std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("escape.txt")).unwrap();
    let err =
        resolve_pre_resolved(Some(&resolved_root), Some(&resolved_data), "escape.txt").unwrap_err();
    assert!(err.contains("outside the project root"), "{err}");
}

#[test]
fn buffer_hit_at_200_buffers_issues_only_target_depth_metadata_calls() {
    let (_tmp, base) = temp_base();
    let root = base.join("project");
    let data = base.join("data");
    let nested = root.join("a/b/c");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(&data).unwrap();

    let mut rel_paths = Vec::with_capacity(200);
    for i in 0..200 {
        let rel = format!("a/b/c/file_{i:03}.rs");
        fs::write(root.join(&rel), "fn f() {}").unwrap();
        rel_paths.push(rel);
    }
    let path_refs: Vec<&str> = rel_paths.iter().map(String::as_str).collect();
    let state = state_with(root.to_str().unwrap(), &path_refs);

    let resolved_root = resolve_components(&root).unwrap();
    let resolved_data = resolve_components(&data).unwrap();
    let target = "a/b/c/file_199.rs";
    let expected_depth = resolved_root
        .join(target)
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count();

    let (found, calls) = count_symlink_metadata(|| {
        let wanted =
            resolve_pre_resolved(Some(&resolved_root), Some(&resolved_data), target).unwrap();
        find_resolved(&state, &wanted, Some((&root, &resolved_root))).map(|b| b.buffer)
    });
    assert_eq!(found, Some(BufferRef(200)));
    assert_eq!(
        calls, expected_depth,
        "buffer hit at B=200 must issue exactly O(D_path) metadata calls"
    );
    assert!(calls <= 20, "expected <= 20 metadata calls, got {calls}");
}
