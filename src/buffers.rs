//! Pure helpers for the tools: resolving a path the agent gives against the
//! project, finding the open buffer of a file, and cutting the selected text.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use ruvi_plugin_sdk::protocol::{BufferInfo, EditorStateResult, Position};

/// Maximum symlink indirections followed while resolving a path (matches Linux
/// `MAXSYMLINKS`).
const MAX_SYMLINK_DEPTH: usize = 40;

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
pub fn resolve(root: Option<&Path>, data_dir: &Path, raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("path must not be empty".to_owned());
    }
    if raw.contains('\0') {
        return Err("path contains a null byte".to_owned());
    }
    let candidate = Path::new(raw);
    let full = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        let root = root.ok_or("Ruvi has no project root; give an absolute path")?;
        root.join(candidate)
    };
    let resolved = resolve_components(&full)?;
    if let Some(root) = root {
        let resolved_root = resolve_components(root)?;
        if !resolved.starts_with(&resolved_root) {
            return Err("path is outside the project root".to_owned());
        }
    }
    if !data_dir.as_os_str().is_empty() {
        let resolved_data_dir = resolve_components(data_dir)?;
        if resolved.starts_with(&resolved_data_dir) {
            return Err("path is inside the plugin data directory".to_owned());
        }
    }
    Ok(resolved)
}

/// Walks `path` component by component, resolving symlinks (including dangling
/// ones) up to [`MAX_SYMLINK_DEPTH`] hops without requiring trailing segments
/// to exist.
fn resolve_components(path: &Path) -> Result<PathBuf, String> {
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
pub fn find<'a>(state: &'a EditorStateResult, path: &Path) -> Option<&'a BufferInfo> {
    let wanted = canonical(path);
    state.buffers.iter().find(|buf| {
        buf.path
            .as_deref()
            .is_some_and(|p| canonical(&normalize(&state.cwd.join(p))) == wanted)
    })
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
