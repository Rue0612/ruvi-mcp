//! Interactive `:Mcp` floating status panel, copyable setup transcript tab,
//! and serialized UI worker thread.

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread;

use ruvi_plugin_sdk::host::Host;
use ruvi_plugin_sdk::protocol::{
    Level, MessageParams, Position, Span, StreamCloseParams, StreamOpenParams, StreamOpenResult,
    StreamWriteParams, Style, TabOpenParams, TabOpenResult, UiOpenResult, UiUpdateParams, View,
    ViewId, ViewKey, ViewKind, ViewRef, methods,
};
use serde_json::{Value, json};

/// Title shown in the floating status panel border.
pub const PANEL_TITLE: &str = "MCP Bridge";
/// Title shown on the copyable setup transcript tab.
pub const SETUP_TAB_TITLE: &str = "MCP Setup";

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
    push_state_lines(&mut lines, &snapshot.state);
    lines.push(Vec::new());
    push_client_lines(&mut lines, &snapshot.clients);
    lines.push(Vec::new());
    push_setup_summary(&mut lines, &snapshot.exe_path);

    View {
        kind: ViewKind::Float,
        title: Some(PANEL_TITLE.to_owned()),
        width: Some(74),
        height: Some(68),
        lines,
        list: false,
        keys: vec![
            view_key("c", actions::SETUP, "setup tab"),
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
        BridgeState::Stopped => "Bridge status: stopped (run `:Mcp start` to listen)\n".to_owned(),
        BridgeState::Starting => "Bridge status: starting...\n".to_owned(),
        BridgeState::Error(err) => format!("Bridge error: {err}\n"),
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
         Agents connect automatically to the Ruvi instance whose project contains\n\
         their working directory. To target a specific socket, pass `--socket <path>`\n\
         or set `RUVI_MCP_SOCKET`.\n"
    )
}

fn push_state_lines(lines: &mut Vec<Vec<Span>>, state: &BridgeState) {
    match state {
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
            lines.push(vec![
                span("Status:  ", Style::Muted),
                span("listening", Style::Ok),
            ]);
            lines.push(vec![
                span("Socket:  ", Style::Muted),
                span(&socket.display().to_string(), Style::Accent),
            ]);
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
            for chunk in wrap_text(msg, 66) {
                lines.push(vec![span(&format!("  {chunk}"), Style::Warn)]);
            }
        }
    }
}

fn push_client_lines(lines: &mut Vec<Vec<Span>>, clients: &[String]) {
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
            lines.push(vec![span(&format!("  - {client}"), Style::Normal)]);
        }
    }
}

fn push_setup_summary(lines: &mut Vec<Vec<Span>>, exe_path: &str) {
    lines.push(vec![span("Connect an MCP agent", Style::Title)]);
    lines.push(vec![
        span("  Generic JSON: ", Style::Muted),
        span(
            &format!("\"ruvi\": {{ \"command\": \"{exe_path}\", \"args\": [\"connect\"] }}"),
            Style::Normal,
        ),
    ]);
    lines.push(vec![
        span("  Claude Code:  ", Style::Muted),
        span(
            &format!("claude mcp add ruvi -- {} connect", shell_quote(exe_path)),
            Style::Normal,
        ),
    ]);
    lines.push(Vec::new());
    lines.push(vec![
        span("Press ", Style::Muted),
        span("c", Style::Key),
        span(" (or run ", Style::Muted),
        span(":Mcp setup", Style::Accent),
        span(") to open a copyable setup tab.", Style::Muted),
    ]);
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
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if !current.is_empty() && current.chars().count() + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Commands processed sequentially by [`UiWorker`] off the stdin reader thread.
enum UiCommand {
    OpenOrUpdate(PanelSnapshot),
    RefreshIfOpen(PanelSnapshot),
    Closed(ViewId),
    OpenSetup { root: String, text: String },
    Notify { level: Level, message: String },
}

/// Serializes plugin-to-Ruvi UI requests on a dedicated worker thread so the
/// stdin reader loop never blocks waiting on [`Host::request`].
#[derive(Clone)]
pub struct UiWorker {
    tx: Sender<UiCommand>,
}

impl UiWorker {
    /// Spawns the UI worker thread backed by `host`.
    #[must_use]
    pub fn spawn(host: Host) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || run_worker(&host, &rx));
        Self { tx }
    }

    pub fn open_or_update(&self, snapshot: PanelSnapshot) {
        let _ = self.tx.send(UiCommand::OpenOrUpdate(snapshot));
    }

    pub fn refresh_if_open(&self, snapshot: PanelSnapshot) {
        let _ = self.tx.send(UiCommand::RefreshIfOpen(snapshot));
    }

    pub fn note_closed(&self, view: ViewId) {
        let _ = self.tx.send(UiCommand::Closed(view));
    }

    pub fn open_setup(&self, root: String, text: String) {
        let _ = self.tx.send(UiCommand::OpenSetup { root, text });
    }

    pub fn notify(&self, level: Level, message: &str) {
        let _ = self.tx.send(UiCommand::Notify {
            level,
            message: message.to_owned(),
        });
    }
}

fn run_worker(host: &Host, rx: &mpsc::Receiver<UiCommand>) {
    let mut panel_view: Option<ViewId> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            UiCommand::OpenOrUpdate(snapshot) => {
                open_or_update_view(host, &mut panel_view, &snapshot);
            }
            UiCommand::RefreshIfOpen(snapshot) => {
                if let Some(view) = panel_view {
                    let params = UiUpdateParams {
                        view,
                        content: build_status_view(&snapshot),
                    };
                    if host
                        .request::<_, Value>(methods::UI_UPDATE, &params)
                        .is_err()
                    {
                        panel_view = None;
                    }
                }
            }
            UiCommand::Closed(view) => {
                if panel_view == Some(view) {
                    panel_view = None;
                }
            }
            UiCommand::OpenSetup { root, text } => {
                if let Some(view) = panel_view.take() {
                    let _ = host.request::<_, Value>(methods::UI_CLOSE, &ViewRef { view });
                }
                open_setup_tab(host, root, text);
            }
            UiCommand::Notify { level, message } => {
                let params = MessageParams { message, level };
                if let Err(err) = host.request::<_, Value>(methods::UI_NOTIFY, &params) {
                    eprintln!("ruvi-mcp: cannot show a message: {err}");
                }
            }
        }
    }
}

fn open_or_update_view(host: &Host, panel_view: &mut Option<ViewId>, snapshot: &PanelSnapshot) {
    let view_content = build_status_view(snapshot);
    if let Some(view) = *panel_view {
        let params = UiUpdateParams {
            view,
            content: view_content.clone(),
        };
        if host
            .request::<_, Value>(methods::UI_UPDATE, &params)
            .is_ok()
        {
            return;
        }
        *panel_view = None;
    }
    match host.request::<_, UiOpenResult>(methods::UI_OPEN, &view_content) {
        Ok(opened) => *panel_view = Some(opened.view),
        Err(err) => eprintln!("ruvi-mcp: cannot open status panel: {err}"),
    }
}

fn open_setup_tab(host: &Host, root: String, text: String) {
    let params = TabOpenParams {
        root,
        title: Some(SETUP_TAB_TITLE.to_owned()),
        focus: true,
        transcript: true,
        chat: false,
        home: false,
        at_start: false,
    };
    let opened: TabOpenResult = match host.request(methods::TAB_OPEN, &params) {
        Ok(result) => result,
        Err(err) => {
            eprintln!("ruvi-mcp: cannot open setup tab: {err}");
            return;
        }
    };
    let Some(buffer) = opened.buffer else {
        eprintln!("ruvi-mcp: setup tab opened without a transcript buffer");
        return;
    };
    let stream_open = StreamOpenParams {
        buffer,
        at: Position { line: 0, col: 0 },
    };
    let stream: StreamOpenResult = match host.request(methods::EDITOR_STREAM_OPEN, &stream_open) {
        Ok(result) => result,
        Err(err) => {
            eprintln!("ruvi-mcp: cannot open setup stream: {err}");
            return;
        }
    };
    let write_ok = host
        .request::<_, Value>(
            methods::EDITOR_STREAM_WRITE,
            &StreamWriteParams {
                stream: stream.stream,
                text,
            },
        )
        .is_ok();
    let _ = host.request::<_, Value>(
        methods::EDITOR_STREAM_CLOSE,
        &StreamCloseParams {
            stream: stream.stream,
            cancel: !write_ok,
        },
    );
}

#[cfg(test)]
#[path = "panel_tests.rs"]
mod tests;
