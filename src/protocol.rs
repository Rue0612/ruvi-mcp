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
    pub const REVIEW_RESOLVED: &str = "review/resolved";
    pub const LOG: &str = "log";
    pub const UI_NOTIFY: &str = "ui/notify";
    pub const UI_CONFIRM: &str = "ui/confirm";
    pub const EDITOR_STATE: &str = "editor/state";
    pub const EDITOR_TEXT: &str = "editor/text";
    pub const EDITOR_OPEN: &str = "editor/open";
    pub const EDITOR_DIAGNOSTICS: &str = "editor/diagnostics";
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
}
