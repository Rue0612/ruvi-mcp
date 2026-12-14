//! Pure helpers for the tools: resolving a path the agent gives against the
//! project, finding the open buffer of a file, and cutting the selected text.

use std::path::{Component, Path, PathBuf};

use crate::protocol::{BufferInfo, EditorState, Position};

/// Resolves a path given by an agent: absolute paths stay, relative ones are
/// taken from the project root.
pub fn resolve(root: Option<&Path>, raw: &str) -> Result<PathBuf, String> {
    let path = Path::new(raw);
    if path.is_absolute() {
        return Ok(normalize(path));
    }
    let root = root.ok_or("Ruvi has no project root; give an absolute path")?;
    Ok(normalize(&root.join(path)))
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
pub fn find<'a>(state: &'a EditorState, path: &Path) -> Option<&'a BufferInfo> {
    let wanted = canonical(path);
    state.buffers.iter().find(|buf| {
        buf.path
            .as_deref()
            .is_some_and(|p| canonical(&normalize(&state.cwd.join(p))) == wanted)
    })
}

/// The canonical path when the file exists, else the normalized one.
fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| normalize(path))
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
