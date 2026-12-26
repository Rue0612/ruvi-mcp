//! The part of Ruvi's plugin API (protocol version 1) that this plugin uses.
//!
//! Field names and shapes follow Ruvi's `:help plugin-api`. Lines and columns
//! are 0-based and a column counts Unicode characters.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Plugin protocol version this plugin speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// JSON-RPC error code for malformed JSON input.
pub const PARSE_ERROR: i64 = -32700;
/// JSON-RPC error code for an invalid or rejected request.
pub const INVALID_REQUEST: i64 = -32600;
/// JSON-RPC error code for a method nobody implements.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC error code for parameters that do not fit the method.
pub const INVALID_PARAMS: i64 = -32602;
/// JSON-RPC error code for internal server or host failures.
pub const INTERNAL_ERROR: i64 = -32603;

/// Method names, as in Ruvi's `ruvi_protocols::plugin::methods`.
pub mod methods {
    pub const INITIALIZE: &str = "initialize";
    pub const INITIALIZED: &str = "initialized";
    pub const SHUTDOWN: &str = "shutdown";
    pub const EXIT: &str = "exit";
    pub const COMMAND_RUN: &str = "command/run";
    pub const UI_KEY: &str = "ui/key";
    pub const UI_CLOSED: &str = "ui/closed";
    pub const REVIEW_RESOLVED: &str = "review/resolved";
    pub const LOG: &str = "log";
    pub const UI_OPEN: &str = "ui/open";
    pub const UI_UPDATE: &str = "ui/update";
    pub const UI_CLOSE: &str = "ui/close";
    pub const UI_NOTIFY: &str = "ui/notify";
    pub const UI_CONFIRM: &str = "ui/confirm";
    pub const TAB_OPEN: &str = "tab/open";
    pub const TAB_FOCUS: &str = "tab/focus";
    pub const EDITOR_STATE: &str = "editor/state";
    pub const EDITOR_TEXT: &str = "editor/text";
    pub const EDITOR_OPEN: &str = "editor/open";
    pub const EDITOR_DIAGNOSTICS: &str = "editor/diagnostics";
    pub const EDITOR_STREAM_OPEN: &str = "editor/stream/open";
    pub const EDITOR_STREAM_WRITE: &str = "editor/stream/write";
    pub const EDITOR_STREAM_CLOSE: &str = "editor/stream/close";
    pub const REVIEW_PROPOSE: &str = "review/propose";
}

/// Grants this plugin needs, as named in the `[plugin.ruvi-mcp]` `allow` list.
pub const REQUIRED_GRANTS: &[&str] = &[
    "ui",
    "editor-read",
    "project-read",
    "review",
    "listen-local",
];

/// `initialize` parameters (Ruvi → plugin).
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    pub protocol_version: u32,
    #[serde(default)]
    pub granted: Vec<String>,
    pub data_dir: PathBuf,
    #[serde(default)]
    pub root: Option<PathBuf>,
}

/// A position in a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    /// 0-based line.
    pub line: usize,
    /// 0-based column, in Unicode characters.
    pub col: usize,
}

/// One replacement of the text between `start` and `end`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextEdit {
    /// Start of the replaced range (inclusive).
    pub start: Position,
    /// End of the replaced range (exclusive); equal to `start` to insert.
    pub end: Position,
    /// New text for the range; empty to delete.
    pub text: String,
}

/// One buffer in `editor/state`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BufferInfo {
    pub buffer: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filetype: Option<String>,
    pub version: u64,
    pub modified: bool,
}

/// `editor/state` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorState {
    pub cwd: PathBuf,
    pub mode: String,
    pub active: u64,
    pub cursor: Position,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<(Position, Position)>,
    pub buffers: Vec<BufferInfo>,
}

/// An inclusive range of lines for `editor/text`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRange {
    pub start: usize,
    pub end: usize,
}

/// `editor/text` parameters.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct TextParams {
    pub buffer: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<LineRange>,
}

/// `editor/text` result.
#[derive(Clone, Debug, Deserialize)]
pub struct TextResult {
    pub text: String,
    pub version: u64,
}

/// `editor/open` parameters.
#[derive(Clone, Debug, Serialize)]
pub struct OpenParams {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub col: Option<usize>,
}

/// `editor/open` result.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct OpenResult {
    pub buffer: u64,
}

/// `editor/diagnostics` parameters.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct DiagnosticsParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buffer: Option<u64>,
}

/// `ui/notify` parameters; `level` is `info`, `warn` or `error`.
#[derive(Clone, Debug, Serialize)]
pub struct NotifyParams {
    pub message: String,
    pub level: String,
}

/// One answer in a `ui/confirm` question.
#[derive(Clone, Debug, Serialize)]
pub struct ConfirmChoice {
    pub id: String,
    pub label: String,
    pub shortcut: char,
}

/// `ui/confirm` parameters.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmParams {
    pub title: String,
    pub message: String,
    pub choices: Vec<ConfirmChoice>,
    pub cancel_id: String,
}

/// `ui/confirm` result.
#[derive(Clone, Debug, Deserialize)]
pub struct ConfirmResult {
    #[serde(default)]
    pub choice: Option<String>,
}

/// One file of a `review/propose` call.
#[derive(Clone, Debug, Serialize)]
pub struct ReviewChange {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    pub edits: Vec<TextEdit>,
}

/// `review/propose` parameters.
#[derive(Clone, Debug, Serialize)]
pub struct ReviewParams {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub changes: Vec<ReviewChange>,
}

/// `review/propose` result.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct ReviewProposed {
    pub review: u64,
}

/// `review/resolved` parameters (Ruvi → plugin), passed on to the agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewResolved {
    pub review: u64,
    /// `accepted`, `partial` or `rejected`.
    pub decision: String,
    #[serde(default)]
    pub applied: Vec<serde_json::Value>,
}

/// `command/run` parameters.
#[derive(Clone, Debug, Deserialize)]
pub struct CommandRunParams {
    pub name: String,
    #[serde(default)]
    pub args: String,
}

/// A styled text run inside a [`View`] line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub text: String,
    pub style: String,
}

/// A single-key binding declared by a [`View`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewKey {
    pub key: String,
    pub action: String,
    pub desc: String,
}

/// `ui/open` parameters and content of `ui/update`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u8>,
    pub lines: Vec<Vec<Span>>,
    pub list: bool,
    pub keys: Vec<ViewKey>,
}

/// `ui/open` result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct UiOpenResult {
    pub view: u64,
}

/// `ui/update` parameters.
#[derive(Clone, Debug, Serialize)]
pub struct UiUpdateParams {
    pub view: u64,
    #[serde(flatten)]
    pub content: View,
}

/// `ui/close` parameters and `ui/closed` notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewRef {
    pub view: u64,
}

/// `ui/key` notification parameters.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UiKeyParams {
    pub view: u64,
    pub action: String,
}

/// `tab/open` parameters for a read-only transcript tab.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabOpenParams {
    pub root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub focus: bool,
    pub transcript: bool,
}

/// `tab/open` result.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct TabOpenResult {
    pub tab: u64,
    #[serde(default)]
    pub buffer: Option<u64>,
}

/// `tab/focus` parameters.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct TabFocusParams {
    pub tab: u64,
}

/// `editor/stream/open` parameters.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct StreamOpenParams {
    pub buffer: u64,
    pub at: Position,
}

/// `editor/stream/open` result.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct StreamOpenResult {
    pub stream: u64,
}

/// `editor/stream/write` parameters.
#[derive(Clone, Debug, Serialize)]
pub struct StreamWriteParams {
    pub stream: u64,
    pub text: String,
}

/// `editor/stream/close` parameters.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct StreamCloseParams {
    pub stream: u64,
    pub cancel: bool,
}

#[cfg(test)]
mod tests {
    use super::TabOpenResult;

    #[test]
    fn tab_open_result_reads_tab_and_buffer() {
        let with_buffer: TabOpenResult =
            serde_json::from_str(r#"{"tab":7,"buffer":42}"#).expect("deserialize tab/open result");
        assert_eq!(with_buffer.tab, 7);
        assert_eq!(with_buffer.buffer, Some(42));

        let without_buffer: TabOpenResult = serde_json::from_str(r#"{"tab":7}"#)
            .expect("deserialize tab/open result without buffer");
        assert_eq!(without_buffer.tab, 7);
        assert_eq!(without_buffer.buffer, None);
    }
}
