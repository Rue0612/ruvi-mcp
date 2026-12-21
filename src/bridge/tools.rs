//! The MCP tools (decision 0007 in Ruvi). Each one is a thin call to Ruvi's
//! plugin API; errors go back to the agent as tool errors it can read.

use std::path::PathBuf;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use serde::Serialize;
use serde_json::{Value, json};

use super::Bridge;
use super::params::{GetDiagnostics, OpenFile, ProposeEdit, ReadBuffer, ShowMessage};
use crate::buffers;
use crate::protocol::{
    DiagnosticsParams, EditorState, LineRange, NotifyParams, OpenParams, OpenResult, ReviewChange,
    ReviewParams, ReviewProposed, TextParams, TextResult, methods,
};

/// Title of a review when the agent gives none.
const DEFAULT_REVIEW_TITLE: &str = "Edit proposed by an agent";

type ToolResult = Result<String, String>;

fn to_text<T: Serialize>(value: &T) -> ToolResult {
    serde_json::to_string_pretty(value).map_err(|err| err.to_string())
}

#[tool_router(vis = "pub(super)")]
impl Bridge {
    #[tool(description = "Open a file in Ruvi and show it to the user, optionally at a line.")]
    async fn open_file(&self, Parameters(args): Parameters<OpenFile>) -> ToolResult {
        let path = self.resolve(&args.path)?;
        let params = OpenParams {
            path: path_string(&path),
            line: args.line,
            col: args.col,
        };
        let opened: OpenResult = self
            .host
            .request(methods::EDITOR_OPEN, &params)
            .await
            .map_err(|e| e.to_string())?;
        to_text(&json!({ "buffer": opened.buffer, "path": path }))
    }

    #[tool(
        description = "List the buffers open in Ruvi (path, filetype, version, unsaved \
        changes), the active buffer, the cursor and the mode."
    )]
    async fn get_open_buffers(&self) -> ToolResult {
        let state = self.state().await?;
        to_text(&json!({
            "active": state.active,
            "cursor": state.cursor,
            "mode": state.mode,
            "buffers": state.buffers,
        }))
    }

    #[tool(
        description = "Read the text of an open buffer as the user sees it, unsaved \
        changes included, and its version. Use lines to read only part of it."
    )]
    async fn read_buffer(&self, Parameters(args): Parameters<ReadBuffer>) -> ToolResult {
        let state = self.state().await?;
        let (buffer, path) = self.buffer_of(&state, args.path.as_deref())?;
        let lines = match (args.start_line, args.end_line) {
            (None, None) => None,
            (start, end) => Some(LineRange {
                start: start.unwrap_or(0),
                end: end.unwrap_or(usize::MAX),
            }),
        };
        let text: TextResult = self
            .host
            .request(methods::EDITOR_TEXT, &TextParams { buffer, lines })
            .await
            .map_err(|e| e.to_string())?;
        to_text(
            &json!({ "buffer": buffer, "path": path, "version": text.version, "text": text.text }),
        )
    }

    #[tool(
        description = "The user's current selection in Ruvi: file, mode, range and text. \
        selection is null when nothing is selected."
    )]
    async fn get_selection(&self) -> ToolResult {
        let state = self.state().await?;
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
        let text: TextResult = self
            .host
            .request(
                methods::EDITOR_TEXT,
                &TextParams {
                    buffer: state.active,
                    lines,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        let selected = buffers::selected_text(&state.mode, start, end, &text.text);
        to_text(&json!({
            "path": path,
            "mode": state.mode,
            "selection": { "start": start, "end": end, "text": selected },
        }))
    }

    #[tool(
        description = "Diagnostics (errors, warnings) from Ruvi's language servers, for one \
        open buffer or for all of them."
    )]
    async fn get_diagnostics(&self, Parameters(args): Parameters<GetDiagnostics>) -> ToolResult {
        let buffer = match args.path.as_deref() {
            Some(raw) => Some(self.buffer_of(&self.state().await?, Some(raw))?.0),
            None => None,
        };
        let found: Value = self
            .host
            .request(methods::EDITOR_DIAGNOSTICS, &DiagnosticsParams { buffer })
            .await
            .map_err(|e| e.to_string())?;
        to_text(&found)
    }

    #[tool(
        description = "Propose edits to one file. Ruvi shows them as a diff the user \
        accepts or rejects hunk by hunk; nothing changes until they decide. Answers with the \
        decision: accepted, partial or rejected, and what was applied."
    )]
    async fn propose_edit(&self, Parameters(args): Parameters<ProposeEdit>) -> ToolResult {
        let path = self.resolve(&args.path)?;
        let params = ReviewParams {
            title: args
                .title
                .unwrap_or_else(|| DEFAULT_REVIEW_TITLE.to_owned()),
            description: args.description,
            changes: vec![ReviewChange {
                path: path_string(&path),
                version: args.version,
                edits: args.edits,
            }],
        };
        let proposed: ReviewProposed = self
            .host
            .request(methods::REVIEW_PROPOSE, &params)
            .await
            .map_err(|e| e.to_string())?;
        let resolved = self
            .reviews
            .wait(proposed.review)
            .await
            .ok_or("Ruvi stopped the bridge before the user decided")?;
        to_text(&resolved)
    }

    #[tool(description = "Show a short message to the user on Ruvi's command line.")]
    async fn show_message(&self, Parameters(args): Parameters<ShowMessage>) -> ToolResult {
        let params = NotifyParams {
            message: args.message,
            level: args.level.unwrap_or_default().as_str().to_owned(),
        };
        let _: Value = self
            .host
            .request(methods::UI_NOTIFY, &params)
            .await
            .map_err(|e| e.to_string())?;
        Ok("shown".to_owned())
    }
}

impl Bridge {
    fn resolve(&self, raw: &str) -> Result<PathBuf, String> {
        buffers::resolve(self.session.root.as_deref(), &self.session.data_dir, raw)
    }

    async fn state(&self) -> Result<EditorState, String> {
        self.host
            .request(methods::EDITOR_STATE, &json!({}))
            .await
            .map_err(|e| e.to_string())
    }

    /// The buffer of `raw`, or the active buffer without a path.
    fn buffer_of(
        &self,
        state: &EditorState,
        raw: Option<&str>,
    ) -> Result<(u64, Option<PathBuf>), String> {
        let Some(raw) = raw else {
            let path = state
                .buffers
                .iter()
                .find(|b| b.buffer == state.active)
                .and_then(|b| b.path.clone());
            return Ok((state.active, path));
        };
        let path = self.resolve(raw)?;
        buffers::find(state, &path)
            .map(|b| (b.buffer, Some(path.clone())))
            .ok_or_else(|| {
                format!(
                    "{} is not open in Ruvi; open it with open_file first",
                    path.display()
                )
            })
    }
}

fn path_string(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}
