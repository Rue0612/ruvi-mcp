//! The MCP tools (decision 0007 in Ruvi). Each one is a thin synchronous call
//! to Ruvi's plugin API; errors go back to the agent as tool errors it can read.

use std::path::{Path, PathBuf};

use ruvi_plugin_sdk::protocol::{
    BufferRef, EditorDiagnosticsParams, EditorOpenParams, EditorOpenResult, EditorStateResult,
    EditorTextParams, EditorTextResult, INVALID_PARAMS, LineRange, MessageParams, OpenTarget,
    ReviewFileChange, ReviewLayout, ReviewProposeParams, ReviewProposeResult, methods,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::Bridge;
use super::params::{GetDiagnostics, OpenFile, ProposeEdit, ReadBuffer, ShowMessage};
use super::schemas::{
    TOOL_GET_DIAGNOSTICS, TOOL_GET_OPEN_BUFFERS, TOOL_GET_SELECTION, TOOL_OPEN_FILE,
    TOOL_PROPOSE_EDIT, TOOL_READ_BUFFER, TOOL_SHOW_MESSAGE,
};
use crate::buffers;

/// Title of a review when the agent gives none.
const DEFAULT_REVIEW_TITLE: &str = "Edit proposed by an agent";

pub(super) type ToolResult = Result<String, String>;

fn to_text<T: Serialize>(value: &T) -> ToolResult {
    serde_json::to_string_pretty(value).map_err(|err| err.to_string())
}

fn parse_args<T: DeserializeOwned>(arguments: Value) -> Result<T, (i64, String)> {
    let normalized = if arguments.is_null() {
        json!({})
    } else {
        arguments
    };
    serde_json::from_value(normalized)
        .map_err(|err| (INVALID_PARAMS, format!("invalid tool arguments: {err}")))
}

impl Bridge {
    /// Dispatches one MCP `tools/call` invocation by tool name.
    pub(super) fn call_tool(
        &self,
        name: &str,
        arguments: Value,
    ) -> Result<ToolResult, (i64, String)> {
        match name {
            TOOL_OPEN_FILE => Ok(self.open_file(&parse_args(arguments)?)),
            TOOL_GET_OPEN_BUFFERS => Ok(self.get_open_buffers()),
            TOOL_READ_BUFFER => Ok(self.read_buffer(&parse_args(arguments)?)),
            TOOL_GET_SELECTION => Ok(self.get_selection()),
            TOOL_GET_DIAGNOSTICS => Ok(self.get_diagnostics(&parse_args(arguments)?)),
            TOOL_PROPOSE_EDIT => Ok(self.propose_edit(parse_args(arguments)?)),
            TOOL_SHOW_MESSAGE => Ok(self.show_message(&parse_args(arguments)?)),
            _ => Err((INVALID_PARAMS, format!("unknown tool {name}"))),
        }
    }

    fn open_file(&self, args: &OpenFile) -> ToolResult {
        let path = self.resolve(&args.path)?;
        let params = EditorOpenParams {
            path: path_string(&path),
            line: args.line,
            col: args.col,
            target: OpenTarget::Current,
            focus: true,
        };
        let opened: EditorOpenResult = self
            .host
            .request(methods::EDITOR_OPEN, &params)
            .map_err(|e| e.to_string())?;
        to_text(&json!({ "buffer": opened.buffer, "path": path }))
    }

    fn get_open_buffers(&self) -> ToolResult {
        let state = self.state()?;
        to_text(&json!({
            "active": state.active,
            "cursor": state.cursor,
            "mode": state.mode,
            "buffers": state.buffers,
        }))
    }

    fn read_buffer(&self, args: &ReadBuffer) -> ToolResult {
        let state = self.state()?;
        let (buffer, path) = self.buffer_of(&state, args.path.as_deref())?;
        let lines = match (args.start_line, args.end_line) {
            (None, None) => None,
            (start, end) => Some(LineRange {
                start: start.unwrap_or(0),
                end: end.unwrap_or(usize::MAX),
            }),
        };
        let text: EditorTextResult = self
            .host
            .request(methods::EDITOR_TEXT, &EditorTextParams { buffer, lines })
            .map_err(|e| e.to_string())?;
        to_text(
            &json!({ "buffer": buffer, "path": path, "version": text.version, "text": text.text }),
        )
    }

    fn get_selection(&self) -> ToolResult {
        let state = self.state()?;
        let path = state
            .buffers
            .iter()
            .find(|b| b.buffer == state.active)
            .and_then(|b| b.path.clone());
        let Some((start, end)) = state.selection else {
            return to_text(&json!({ "path": path, "mode": state.mode, "selection": Value::Null }));
        };
        let lines = Some(LineRange {
            start: start.line,
            end: end.line,
        });
        let text: EditorTextResult = self
            .host
            .request(
                methods::EDITOR_TEXT,
                &EditorTextParams {
                    buffer: state.active,
                    lines,
                },
            )
            .map_err(|e| e.to_string())?;
        let selected = buffers::selected_text(&state.mode, start, end, &text.text);
        to_text(&json!({
            "path": path,
            "mode": state.mode,
            "selection": { "start": start, "end": end, "text": selected },
        }))
    }

    fn get_diagnostics(&self, args: &GetDiagnostics) -> ToolResult {
        let buffer = match args.path.as_deref() {
            Some(raw) => Some(self.buffer_of(&self.state()?, Some(raw))?.0),
            None => None,
        };
        let found: Value = self
            .host
            .request(
                methods::EDITOR_DIAGNOSTICS,
                &EditorDiagnosticsParams { buffer },
            )
            .map_err(|e| e.to_string())?;
        to_text(&found)
    }

    fn propose_edit(&self, args: ProposeEdit) -> ToolResult {
        let path = self.resolve(&args.path)?;
        let params = ReviewProposeParams {
            title: Some(
                args.title
                    .unwrap_or_else(|| DEFAULT_REVIEW_TITLE.to_owned()),
            ),
            description: args.description,
            layout: ReviewLayout::SideBySide,
            changes: vec![ReviewFileChange {
                path: Some(path_string(&path)),
                buffer: None,
                version: args.version,
                edits: args.edits,
                delete: false,
            }],
        };
        let proposed: ReviewProposeResult = self
            .host
            .request(methods::REVIEW_PROPOSE, &params)
            .map_err(|e| e.to_string())?;
        let resolved = self
            .reviews
            .wait(proposed.review)
            .ok_or("Ruvi stopped the bridge before the user decided")?;
        to_text(&resolved)
    }

    fn show_message(&self, args: &ShowMessage) -> ToolResult {
        let message: String = args
            .message
            .chars()
            .filter(|&ch| {
                matches!(ch, '\n' | '\t') || !crate::approvals::is_unsafe_display_char(ch)
            })
            .collect();
        let params = MessageParams {
            message,
            level: args.level.unwrap_or_default().to_protocol(),
        };
        let _: Value = self
            .host
            .request(methods::UI_NOTIFY, &params)
            .map_err(|e| e.to_string())?;
        Ok("shown".to_owned())
    }

    fn resolve(&self, raw: &str) -> Result<PathBuf, String> {
        if raw.is_empty() {
            return Err("path must not be empty".to_owned());
        }
        if raw.contains('\0') {
            return Err("path contains a null byte".to_owned());
        }
        let resolved_root = self
            .session
            .resolved_root()
            .transpose()
            .map_err(str::to_owned)?;
        let resolved_data_dir = self
            .session
            .resolved_data_dir()
            .transpose()
            .map_err(str::to_owned)?;
        buffers::resolve_pre_resolved(resolved_root, resolved_data_dir, raw)
    }

    fn state(&self) -> Result<EditorStateResult, String> {
        self.host
            .request(methods::EDITOR_STATE, &json!({}))
            .map_err(|e| e.to_string())
    }

    /// The buffer of `raw`, or the active buffer without a path.
    fn buffer_of(
        &self,
        state: &EditorStateResult,
        raw: Option<&str>,
    ) -> Result<(BufferRef, Option<PathBuf>), String> {
        let Some(raw) = raw else {
            let path = state
                .buffers
                .iter()
                .find(|b| b.buffer == state.active)
                .and_then(|b| b.path.clone());
            return Ok((state.active, path));
        };
        let path = self.resolve(raw)?;
        buffers::find_resolved(state, &path, self.session.root_pair())
            .map(|b| (b.buffer, Some(path.clone())))
            .ok_or_else(|| {
                format!(
                    "{} is not open in Ruvi; open it with open_file first",
                    path.display()
                )
            })
    }
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
