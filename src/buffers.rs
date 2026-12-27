//! Pure helpers for the tools: resolving a path the agent gives against the
//! project, finding the open buffer of a file, and cutting the selected text.

use std::borrow::Cow;
#[cfg(test)]
use std::cell::Cell;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use ruvi_plugin_sdk::protocol::{BufferInfo, EditorStateResult, Position};

/// Maximum symlink indirections followed while resolving a path (matches Linux
/// `MAXSYMLINKS`).
const MAX_SYMLINK_DEPTH: usize = 40;

#[cfg(test)]
thread_local! {
    static SYMLINK_METADATA_CALLS: Cell<usize> = const { Cell::new(0) };
}

enum Step {
    Prefix(OsString),
    Root,
    Cur,
    Parent,
    Normal(OsString),
}

/// Resolves a path given by an agent, following symlinks safely (including
/// dangling symlinks), confining it to `root` when present, and denying any
/// path inside the plugin's `data_dir`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "preserved helper for callers with unresolved boundaries; hot paths use resolve_pre_resolved"
    )
)]
pub fn resolve(root: Option<&Path>, data_dir: &Path, raw: &str) -> Result<PathBuf, String> {
    validate_raw_path(raw)?;
    let resolved_root = root.map(resolve_components).transpose()?;
    let resolved_data_dir = (!data_dir.as_os_str().is_empty())
        .then(|| resolve_components(data_dir))
        .transpose()?;
    resolve_pre_resolved(resolved_root.as_deref(), resolved_data_dir.as_deref(), raw)
}

/// Resolves a path given by an agent against pre-resolved `resolved_root` and
/// `resolved_data_dir` boundaries.
///
/// The agent-supplied `raw` path is still resolved live on every call so newly
/// created symlink escapes are rejected immediately without cache staleness.
pub fn resolve_pre_resolved(
    resolved_root: Option<&Path>,
    resolved_data_dir: Option<&Path>,
    raw: &str,
) -> Result<PathBuf, String> {
    validate_raw_path(raw)?;
    let candidate = Path::new(raw);
    let full = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        let root = resolved_root.ok_or("Ruvi has no project root; give an absolute path")?;
        root.join(candidate)
    };
    let resolved = resolve_components(&full)?;
    if let Some(root) = resolved_root
        && !resolved.starts_with(root)
    {
        return Err("path is outside the project root".to_owned());
    }
    if let Some(data_dir) = resolved_data_dir
        && resolved.starts_with(data_dir)
    {
        return Err("path is inside the plugin data directory".to_owned());
    }
    Ok(resolved)
}

fn validate_raw_path(raw: &str) -> Result<(), String> {
    if raw.is_empty() {
        return Err("path must not be empty".to_owned());
    }
    if raw.contains('\0') {
        return Err("path contains a null byte".to_owned());
    }
    Ok(())
}

/// Walks `path` component by component, resolving symlinks (including dangling
/// ones) up to [`MAX_SYMLINK_DEPTH`] hops without requiring trailing segments
/// to exist.
pub(crate) fn resolve_components(path: &Path) -> Result<PathBuf, String> {
    reject_null_bytes(path)?;
    let mut current = PathBuf::new();
    let mut queue = VecDeque::new();
    push_back_components(&mut queue, path);
    let mut symlink_hops = 0usize;
    let mut missing_depth = 0usize;

    while let Some(step) = queue.pop_front() {
        match step {
            Step::Prefix(prefix) => {
                current.push(prefix);
                missing_depth = 0;
            }
            Step::Root => {
                current.push(std::path::MAIN_SEPARATOR_STR);
                missing_depth = 0;
            }
            Step::Cur => {}
            Step::Parent => {
                current.pop();
                missing_depth = missing_depth.saturating_sub(1);
            }
            Step::Normal(segment) => {
                current.push(&segment);
                if missing_depth > 0 {
                    missing_depth += 1;
                    continue;
                }
                #[cfg(test)]
                SYMLINK_METADATA_CALLS.with(|calls| calls.set(calls.get() + 1));
                match fs::symlink_metadata(&current) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        symlink_hops += 1;
                        if symlink_hops > MAX_SYMLINK_DEPTH {
                            return Err("path contains too many symlink indirections".to_owned());
                        }
                        let target = fs::read_link(&current)
                            .map_err(|err| format!("cannot read symlink: {err}"))?;
                        reject_null_bytes(&target)?;
                        current.pop();
                        if target.is_absolute() {
                            current.clear();
                        }
                        push_front_components(&mut queue, &target);
                    }
                    Ok(_) => {}
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        missing_depth = 1;
                    }
                    Err(err) => return Err(format!("cannot inspect path: {err}")),
                }
            }
        }
    }
    Ok(current)
}

fn reject_null_bytes(path: &Path) -> Result<(), String> {
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        Err("path contains a null byte".to_owned())
    } else {
        Ok(())
    }
}

fn to_step(component: Component<'_>) -> Step {
    match component {
        Component::Prefix(prefix) => Step::Prefix(prefix.as_os_str().to_os_string()),
        Component::RootDir => Step::Root,
        Component::CurDir => Step::Cur,
        Component::ParentDir => Step::Parent,
        Component::Normal(segment) => Step::Normal(segment.to_os_string()),
    }
}

fn push_back_components(queue: &mut VecDeque<Step>, path: &Path) {
    for component in path.components() {
        queue.push_back(to_step(component));
    }
}

fn push_front_components(queue: &mut VecDeque<Step>, path: &Path) {
    for component in path.components().rev() {
        queue.push_front(to_step(component));
    }
}

/// Removes `.` and folds `..` without touching the file system, so files
/// that do not exist yet compare too.
#[must_use]
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The open buffer showing `path`, if any. Buffer paths relative to Ruvi's
/// working directory are resolved against it.
#[must_use]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "preserved helper for callers with unresolved paths; hot paths use find_resolved"
    )
)]
pub fn find<'a>(state: &'a EditorStateResult, path: &Path) -> Option<&'a BufferInfo> {
    let wanted = canonical(path);
    find_resolved(state, &wanted, None)
}

/// The open buffer showing an already-resolved `wanted` path, if any.
///
/// When `known_root` provides `(raw_root, resolved_root)` and `state.cwd`
/// matches either path, `resolved_root` is reused without touching the
/// filesystem. Pass 1 matches normalized buffer paths in memory with zero
/// filesystem calls; Pass 2 resolves buffer paths through
/// [`resolve_components`] only when Pass 1 finds no match.
#[must_use]
pub fn find_resolved<'a>(
    state: &'a EditorStateResult,
    wanted: &Path,
    known_root: Option<(&Path, &Path)>,
) -> Option<&'a BufferInfo> {
    if state.buffers.is_empty() {
        return None;
    }
    let resolved_cwd = resolve_cwd(&state.cwd, known_root);

    // Pass 1: pure in-memory normalized comparison (zero syscalls).
    if let Some(buf) = state.buffers.iter().find(|buf| {
        buf.path.as_deref().is_some_and(|p| {
            let candidate = if p.is_absolute() {
                normalize(p)
            } else {
                normalize(&resolved_cwd.join(p))
            };
            candidate == wanted
        })
    }) {
        return Some(buf);
    }

    // Pass 2: symlink-resolving fallback for buffers opened via symlinks.
    state.buffers.iter().find(|buf| {
        buf.path.as_deref().is_some_and(|p| {
            let resolved = if p.is_absolute() {
                canonical(p)
            } else {
                canonical(&resolved_cwd.join(p))
            };
            resolved == wanted
        })
    })
}

fn resolve_cwd<'a>(cwd: &Path, known_root: Option<(&Path, &'a Path)>) -> Cow<'a, Path> {
    if let Some((raw_root, resolved_root)) = known_root
        && (cwd == raw_root || cwd == resolved_root)
    {
        return Cow::Borrowed(resolved_root);
    }
    Cow::Owned(canonical(cwd))
}

/// The symlink-resolved path when inspectable, else the normalized one.
fn canonical(path: &Path) -> PathBuf {
    resolve_components(path).unwrap_or_else(|_| normalize(path))
}

/// The text of a visual selection, given the text of its lines (`start.line`
/// to `end.line`, as `editor/text` answers them). Ruvi's selection includes
/// the character under its end; extra lines after `end.line` are ignored.
/// `None` outside the visual modes.
#[must_use]
pub fn selected_text(
    mode: &str,
    start: Position,
    end: Position,
    lines_text: &str,
) -> Option<String> {
    let count = end.line.checked_sub(start.line)? + 1;
    let lines: Vec<&str> = lines_text.split_inclusive('\n').take(count).collect();
    let last = lines.len().checked_sub(1)?;
    match mode {
        "visual" => Some(
            lines
                .iter()
                .enumerate()
                .map(|(i, line)| {
                    let from = if i == 0 { start.col } else { 0 };
                    let to = if i == last {
                        end.col.saturating_add(1)
                    } else {
                        usize::MAX
                    };
                    slice_chars(line, from, to)
                })
                .collect(),
        ),
        "visual-line" => Some(lines.concat()),
        "visual-block" => {
            let (from, to) = (
                start.col.min(end.col),
                start.col.max(end.col).saturating_add(1),
            );
            let rows: Vec<String> = lines
                .iter()
                .map(|line| slice_chars(line.trim_end_matches('\n'), from, to))
                .collect();
            Some(rows.join("\n"))
        }
        _ => None,
    }
}

fn slice_chars(text: &str, from: usize, to: usize) -> String {
    text.chars()
        .skip(from)
        .take(to.saturating_sub(from))
        .collect()
}

#[cfg(test)]
#[path = "buffers_tests.rs"]
mod tests;
