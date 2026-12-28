//! Interactive `:mcp` floating status panel and copyable setup transcript tab.

use std::path::{Path, PathBuf};

use ruvi_plugin_sdk::protocol::{Span, Style, View, ViewKey, ViewKind};
use serde_json::json;

pub use crate::ui_worker::UiWorker;

/// Title shown in the floating status panel border.
pub const PANEL_TITLE: &str = "MCP Bridge";
/// Title shown on the copyable setup transcript tab.
pub const SETUP_TAB_TITLE: &str = "MCP Setup";
/// Usable text columns inside a 74% float on an 80-column terminal:
/// `floor(80 * 0.74) = 59`, minus 2 border columns and 1 left padding column.
pub const PANEL_TEXT_WIDTH: usize = 56;

/// Key action ids sent back by Ruvi in `ui/key` notifications.
pub mod actions {
    pub const SETUP: &str = "setup";
    pub const START: &str = "start";
    pub const STOP: &str = "stop";
    pub const DISCONNECT: &str = "disconnect";
}

/// Current lifecycle state of the MCP Unix socket listener.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeState {
    Starting,
    Listening(PathBuf),
    Stopped,
    Error(String),
}

/// Point-in-time snapshot rendered in the status panel and setup transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelSnapshot {
    pub state: BridgeState,
    pub clients: Vec<String>,
    pub exe_path: String,
    pub missing_grants: Vec<String>,
    pub root: Option<PathBuf>,
    pub root_is_fallback: bool,
    pub pending_reviews: usize,
}

impl PanelSnapshot {
    /// Short one-line summary for notifications and logs.
    #[must_use]
    pub fn summary(&self) -> String {
        match &self.state {
            BridgeState::Starting => "starting...".to_owned(),
            BridgeState::Listening(socket) => format!(
                "listening on {} ({} active client(s))",
                socket.display(),
                self.clients.len()
            ),
            BridgeState::Stopped => "stopped".to_owned(),
            BridgeState::Error(msg) => msg.clone(),
        }
    }
}

/// Builds the persistent floating status panel [`View`] for `snapshot`.
#[must_use]
pub fn build_status_view(snapshot: &PanelSnapshot) -> View {
    let mut lines = Vec::new();
    push_state_lines(&mut lines, snapshot);
    push_root_lines(
        &mut lines,
        snapshot.root.as_deref(),
        snapshot.root_is_fallback,
    );
    if !snapshot.missing_grants.is_empty() {
        lines.push(Vec::new());
        push_missing_grants_lines(&mut lines, &snapshot.missing_grants);
    }
    lines.push(Vec::new());
    push_client_lines(&mut lines, &snapshot.clients, snapshot.pending_reviews);
    lines.push(Vec::new());
    push_setup_summary(&mut lines, &snapshot.exe_path);

    View {
        kind: ViewKind::Float,
        title: Some(PANEL_TITLE.to_owned()),
        width: Some(74),
        height: Some(82),
        lines,
        list: false,
        cursor: None,
        keys: vec![
            view_key("c", actions::SETUP, "setup"),
            view_key("r", actions::START, "start/retry"),
            view_key("s", actions::STOP, "stop"),
            view_key("d", actions::DISCONNECT, "disconnect"),
        ],
    }
}

/// Builds the plain-text, copyable setup transcript for generic MCP JSON
/// clients and Claude Code.
#[must_use]
pub fn build_setup_transcript(snapshot: &PanelSnapshot) -> String {
    let json_snippet = serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "ruvi": {
                "command": snapshot.exe_path,
                "args": ["connect"]
            }
        }
    }))
    .unwrap_or_default();
    let claude_cmd = format!(
        "claude mcp add ruvi -- {} connect",
        shell_quote(&snapshot.exe_path)
    );
    let socket_line = match &snapshot.state {
        BridgeState::Listening(path) => format!("Active socket: {}\n", path.display()),
        BridgeState::Stopped => "Bridge status: stopped (run `:mcp start` to listen)\n".to_owned(),
        BridgeState::Starting => "Bridge status: starting...\n".to_owned(),
        BridgeState::Error(err) => format!("Bridge error: {err}\n"),
    };
    let root_line = match (&snapshot.root, snapshot.root_is_fallback) {
        (Some(path), true) => format!(
            "Bound root: {} (fallback: no project root; auto-match disabled)\n",
            path.display()
        ),
        (Some(path), false) => format!("Bound root: {}\n", path.display()),
        (None, _) => String::new(),
    };

    format!(
        "# Ruvi MCP Setup\n\
         \n\
         This buffer is read-only and unsaved. Yank any command or JSON block below.\n\
         \n\
         ## Generic MCP JSON configuration\n\
         \n\
         {json_snippet}\n\
         \n\
         ## Claude Code\n\
         \n\
         {claude_cmd}\n\
         \n\
         ## Connection details\n\
         \n\
         {socket_line}\
         {root_line}\
         Agents connect automatically to the Ruvi instance whose project contains\n\
         their working directory. To target a specific socket, pass `--socket <path>`\n\
         or set `RUVI_MCP_SOCKET`.\n"
    )
}

fn push_state_lines(lines: &mut Vec<Vec<Span>>, snapshot: &PanelSnapshot) {
    let degraded = !snapshot.missing_grants.is_empty();
    match &snapshot.state {
        BridgeState::Starting => {
            lines.push(vec![
                span("Status:  ", Style::Muted),
                span("starting", Style::Info),
            ]);
            lines.push(vec![
                span("Socket:  ", Style::Muted),
                span("none", Style::Muted),
            ]);
        }
        BridgeState::Listening(socket) => {
            if degraded {
                lines.push(vec![
                    span("Status:  ", Style::Muted),
                    span("degraded (missing grants)", Style::Warn),
                ]);
            } else {
                lines.push(vec![
                    span("Status:  ", Style::Muted),
                    span("listening", Style::Ok),
                ]);
            }
            push_labeled_value(
                lines,
                "Socket:  ",
                &socket.display().to_string(),
                Style::Accent,
            );
        }
        BridgeState::Stopped => {
            lines.push(vec![
                span("Status:  ", Style::Muted),
                span("stopped", Style::Warn),
            ]);
            lines.push(vec![
                span("Socket:  ", Style::Muted),
                span("none", Style::Muted),
            ]);
        }
        BridgeState::Error(msg) => {
            lines.push(vec![
                span("Status:  ", Style::Muted),
                span("error", Style::Error),
            ]);
            lines.push(vec![
                span("Socket:  ", Style::Muted),
                span("none", Style::Muted),
            ]);
            lines.push(Vec::new());
            lines.push(vec![span("Error details", Style::Error)]);
            push_indented_wrapped(lines, "  ", msg, Style::Warn);
        }
    }
}

fn push_root_lines(lines: &mut Vec<Vec<Span>>, root: Option<&Path>, is_fallback: bool) {
    let Some(root) = root else {
        lines.push(vec![
            span("Root:    ", Style::Muted),
            span("none", Style::Muted),
        ]);
        return;
    };
    let style = if is_fallback {
        Style::Warn
    } else {
        Style::Normal
    };
    push_labeled_value(lines, "Root:    ", &root.display().to_string(), style);
    if is_fallback {
        push_indented_wrapped(
            lines,
            "  ",
            "Fallback: no project root; using data directory.",
            Style::Warn,
        );
        push_indented_wrapped(
            lines,
            "  ",
            "Auto-match unavailable; pass --socket or set RUVI_MCP_SOCKET.",
            Style::Muted,
        );
    }
}

fn push_missing_grants_lines(lines: &mut Vec<Vec<Span>>, missing_grants: &[String]) {
    lines.push(vec![span("Warning: missing grants", Style::Warn)]);
    let list = format!("Missing: {}", missing_grants.join(", "));
    push_indented_wrapped(lines, "  ", &list, Style::Warn);
    push_indented_wrapped(
        lines,
        "  ",
        "Add to allow in [plugin.ruvi-mcp] (:help plugin-api).",
        Style::Muted,
    );
}

fn push_client_lines(lines: &mut Vec<Vec<Span>>, clients: &[String], pending_reviews: usize) {
    let count_style = if clients.is_empty() {
        Style::Muted
    } else {
        Style::Ok
    };
    lines.push(vec![
        span("Clients: ", Style::Muted),
        span(&clients.len().to_string(), count_style),
    ]);
    if clients.is_empty() {
        lines.push(vec![span("  (none connected)", Style::Muted)]);
    } else {
        for client in clients {
            push_prefixed_wrapped(lines, "  - ", "    ", client, Style::Normal);
        }
    }
    if pending_reviews > 0 {
        lines.push(vec![
            span("Reviews: ", Style::Muted),
            span(
                &format!("{pending_reviews} pending (d will cancel)"),
                Style::Warn,
            ),
        ]);
    }
}

fn push_setup_summary(lines: &mut Vec<Vec<Span>>, exe_path: &str) {
    let escaped_exe = serde_json::to_string(exe_path).unwrap_or_else(|_| "\"ruvi-mcp\"".to_owned());
    let json_line = format!("\"ruvi\": {{ \"command\": {escaped_exe}, \"args\": [\"connect\"] }}");
    let claude_line = format!("claude mcp add ruvi -- {} connect", shell_quote(exe_path));

    lines.push(vec![span("Connect an MCP agent", Style::Title)]);
    lines.push(vec![span("Generic JSON:", Style::Muted)]);
    push_indented_wrapped(lines, "  ", &json_line, Style::Normal);
    lines.push(vec![span("Claude Code:", Style::Muted)]);
    push_indented_wrapped(lines, "  ", &claude_line, Style::Normal);
    lines.push(Vec::new());
    lines.push(vec![
        span("Press ", Style::Muted),
        span("c", Style::Key),
        span(" (or ", Style::Muted),
        span(":mcp setup", Style::Accent),
        span(") for a copyable setup tab.", Style::Muted),
    ]);
}

/// Renders `label` followed by `value`, wrapping continuation lines with a
/// two-space indent so every line fits within [`PANEL_TEXT_WIDTH`].
fn push_labeled_value(lines: &mut Vec<Vec<Span>>, label: &str, value: &str, value_style: Style) {
    let first_width = PANEL_TEXT_WIDTH.saturating_sub(label.chars().count());
    let cont_indent = "  ";
    let cont_width = PANEL_TEXT_WIDTH.saturating_sub(cont_indent.len());
    let wrapped = wrap_with_widths(value, first_width, cont_width);
    if wrapped.is_empty() {
        lines.push(vec![span(label, Style::Muted)]);
        return;
    }
    lines.push(vec![
        span(label, Style::Muted),
        span(&wrapped[0], value_style),
    ]);
    for chunk in &wrapped[1..] {
        lines.push(vec![span(&format!("{cont_indent}{chunk}"), value_style)]);
    }
}

fn push_indented_wrapped(lines: &mut Vec<Vec<Span>>, indent: &str, text: &str, style: Style) {
    let width = PANEL_TEXT_WIDTH.saturating_sub(indent.chars().count());
    for chunk in wrap_text(text, width) {
        lines.push(vec![span(&format!("{indent}{chunk}"), style)]);
    }
}

fn push_prefixed_wrapped(
    lines: &mut Vec<Vec<Span>>,
    first_prefix: &str,
    cont_prefix: &str,
    text: &str,
    style: Style,
) {
    let first_width = PANEL_TEXT_WIDTH.saturating_sub(first_prefix.chars().count());
    let cont_width = PANEL_TEXT_WIDTH.saturating_sub(cont_prefix.chars().count());
    let wrapped = wrap_with_widths(text, first_width, cont_width);
    for (idx, chunk) in wrapped.into_iter().enumerate() {
        let prefix = if idx == 0 { first_prefix } else { cont_prefix };
        lines.push(vec![span(&format!("{prefix}{chunk}"), style)]);
    }
}

fn span(text: &str, style: Style) -> Span {
    Span {
        text: text.to_owned(),
        style,
        bg: None,
    }
}

fn view_key(key: &str, action: &str, desc: &str) -> ViewKey {
    ViewKey {
        key: key.to_owned(),
        action: action.to_owned(),
        desc: desc.to_owned(),
    }
}

fn shell_quote(path: &str) -> String {
    if path.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'+' | b':' | b'@')
    }) {
        path.to_owned()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    wrap_with_widths(text, width, width)
}

fn wrap_with_widths(text: &str, first_width: usize, cont_width: usize) -> Vec<String> {
    if first_width == 0 || cont_width == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut limit = first_width;
    for word in text.split_whitespace() {
        let word_len = word.chars().count();
        if !current.is_empty() && current.chars().count() + 1 + word_len > limit {
            lines.push(std::mem::take(&mut current));
            limit = cont_width;
        }
        if word_len <= limit {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
            continue;
        }
        let mut rest = word;
        while !rest.is_empty() {
            let (chunk, tail) = split_long_token(rest, limit);
            if tail.is_empty() {
                current.push_str(chunk);
            } else {
                lines.push(chunk.to_owned());
                limit = cont_width;
            }
            rest = tail;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Splits an unbroken token into a prefix of at most `width` characters and
/// the remaining suffix, preferring to break right after `/`, `,`, or `:`.
fn split_long_token(token: &str, width: usize) -> (&str, &str) {
    let mut split_byte = token.len();
    let mut preferred_byte = None;
    let min_preferred = width / 3;
    for (idx, (byte_pos, ch)) in token.char_indices().enumerate() {
        if idx == width {
            split_byte = byte_pos;
            break;
        }
        if idx + 1 >= min_preferred && matches!(ch, '/' | ',' | ':') {
            preferred_byte = Some(byte_pos + ch.len_utf8());
        }
    }
    if split_byte == token.len() {
        return (token, "");
    }
    let cut = preferred_byte
        .filter(|&b| b <= split_byte)
        .unwrap_or(split_byte);
    token.split_at(cut)
}

#[cfg(test)]
#[path = "panel_tests.rs"]
mod tests;
