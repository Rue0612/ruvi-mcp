//! Tool arguments, as the agent sends them.

use ruvi_plugin_sdk::protocol::{Level as ProtocolLevel, TextEdit};
use serde::Deserialize;

/// Arguments of `open_file`.
#[derive(Debug, Deserialize)]
pub struct OpenFile {
    /// File to open: relative to the project root, or absolute inside it.
    pub path: String,
    /// 0-based line to put the cursor on.
    #[serde(default)]
    pub line: Option<usize>,
    /// 0-based column, in characters.
    #[serde(default)]
    pub col: Option<usize>,
}

/// Arguments of `read_buffer`.
#[derive(Debug, Deserialize)]
pub struct ReadBuffer {
    /// File of an open buffer: relative to the project root, or absolute.
    /// Leave out to read the active buffer.
    #[serde(default)]
    pub path: Option<String>,
    /// First line to read, 0-based. Leave out both lines for the whole buffer.
    #[serde(default)]
    pub start_line: Option<usize>,
    /// Last line to read, inclusive. Defaults to the end of the buffer.
    #[serde(default)]
    pub end_line: Option<usize>,
}

/// Arguments of `get_diagnostics`.
#[derive(Debug, Deserialize)]
pub struct GetDiagnostics {
    /// File of an open buffer. Leave out for every open buffer.
    #[serde(default)]
    pub path: Option<String>,
}

/// Arguments of `propose_edit`.
#[derive(Debug, Deserialize)]
pub struct ProposeEdit {
    /// File to change: relative to the project root, or absolute inside it.
    pub path: String,
    /// Replacements, all referring to the current text of the file. They must
    /// not overlap. Lines and columns are 0-based; columns count characters.
    pub edits: Vec<TextEdit>,
    /// Buffer version the edits refer to (from `read_buffer`). Leave out for
    /// a file that is not open; with it, Ruvi refuses edits to text that
    /// changed since.
    #[serde(default)]
    pub version: Option<u64>,
    /// Short title for the review, such as "Fix the off-by-one in parse".
    #[serde(default)]
    pub title: Option<String>,
    /// Why the change is proposed, shown with the review.
    #[serde(default)]
    pub description: Option<String>,
}

/// Arguments of `show_message`.
#[derive(Debug, Deserialize)]
pub struct ShowMessage {
    /// Text shown on Ruvi's command line.
    pub message: String,
    /// `info` (default), `warn` or `error`.
    #[serde(default)]
    pub level: Option<Level>,
}

/// How a message is shown.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    Info,
    Warn,
    Error,
}

impl Level {
    #[must_use]
    pub const fn to_protocol(self) -> ProtocolLevel {
        match self {
            Self::Info => ProtocolLevel::Info,
            Self::Warn => ProtocolLevel::Warn,
            Self::Error => ProtocolLevel::Error,
        }
    }
}
