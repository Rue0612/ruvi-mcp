//! Serialized UI worker thread for plugin-to-Ruvi interactive RPCs.
//!
//! Keeps blocking [`Host::request`] calls (`ui/open`, `ui/update`, `ui/close`,
//! `ui/notify`, `ui/confirm`, `tab/open`, `tab/focus`, `editor/stream/*`) off
//! the stdin reader thread so responses can always be delivered.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use ruvi_plugin_sdk::host::Host;
use ruvi_plugin_sdk::protocol::{
    Capability, ConfirmChoice, Level, MessageParams, Position, StreamCloseParams, StreamOpenParams,
    StreamOpenResult, StreamWriteParams, TabFocusParams, TabOpenParams, TabOpenResult, TabRef,
    UiConfirmParams, UiConfirmResult, UiOpenResult, UiUpdateParams, ViewId, ViewRef, methods,
};
use serde_json::Value;

use crate::connections::Connections;
use crate::panel::{BridgeState, PanelSnapshot, SETUP_TAB_TITLE, build_status_view};
use crate::plugin::REQUIRED_GRANTS;
use crate::reviews::Reviews;

/// Session-level diagnostics metadata displayed in the status panel.
#[derive(Clone, Debug, Default)]
pub struct PanelMeta {
    pub missing_grants: Vec<String>,
    pub root: Option<PathBuf>,
    pub root_is_fallback: bool,
}

/// Thread-safe handle for assembling a fresh [`PanelSnapshot`] from any thread.
#[derive(Clone)]
pub struct SnapshotSource {
    pub state: Arc<Mutex<BridgeState>>,
    pub meta: Arc<Mutex<PanelMeta>>,
    pub connections: Connections,
    pub reviews: Reviews,
    pub exe_path: Arc<str>,
}

impl SnapshotSource {
    /// Captures a point-in-time [`PanelSnapshot`].
    #[must_use]
    pub fn snapshot(&self) -> PanelSnapshot {
        let state = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let meta = self
            .meta
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        PanelSnapshot {
            state,
            clients: self.connections.snapshot(),
            exe_path: self.exe_path.to_string(),
            missing_grants: meta.missing_grants,
            root: meta.root,
            root_is_fallback: meta.root_is_fallback,
            pending_reviews: self.reviews.pending_count(),
        }
    }
}

/// Returns the grants from [`REQUIRED_GRANTS`] not present in `granted`.
#[must_use]
pub fn missing_grants_for(granted: &[Capability]) -> Vec<String> {
    REQUIRED_GRANTS
        .iter()
        .copied()
        .filter(|g| !granted.contains(g))
        .map(|g| g.name().to_owned())
        .collect()
}

const CONFIRM_DISCONNECT: &str = "disconnect";
const CONFIRM_KEEP: &str = "keep";

type SnapshotBuilder = Box<dyn FnOnce() -> PanelSnapshot + Send>;

/// Commands processed sequentially by [`UiWorker`] off the stdin reader thread.
enum UiCommand {
    OpenOrUpdate(PanelSnapshot),
    RefreshIfOpen(PanelSnapshot),
    Closed(ViewId),
    OpenSetup {
        root: String,
        text: String,
    },
    Notify {
        level: Level,
        message: String,
    },
    ConfirmDisconnect {
        pending: usize,
        reviews: Reviews,
        connections: Connections,
        build_snapshot: SnapshotBuilder,
    },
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

    pub fn confirm_disconnect(
        &self,
        pending: usize,
        reviews: Reviews,
        connections: Connections,
        build_snapshot: impl FnOnce() -> PanelSnapshot + Send + 'static,
    ) {
        let _ = self.tx.send(UiCommand::ConfirmDisconnect {
            pending,
            reviews,
            connections,
            build_snapshot: Box::new(build_snapshot),
        });
    }
}

struct CachedSetupTab {
    tab: TabRef,
    text: String,
}

fn run_worker(host: &Host, rx: &Receiver<UiCommand>) {
    let mut panel_view: Option<ViewId> = None;
    let mut setup_tab: Option<CachedSetupTab> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            UiCommand::OpenOrUpdate(snapshot) => {
                open_or_update_view(host, &mut panel_view, &snapshot);
            }
            UiCommand::RefreshIfOpen(snapshot) => {
                refresh_view(host, &mut panel_view, &snapshot);
            }
            UiCommand::Closed(view) => {
                if panel_view == Some(view) {
                    panel_view = None;
                }
            }
            UiCommand::OpenSetup { root, text } => {
                handle_open_setup(host, &mut panel_view, &mut setup_tab, root, text);
            }
            UiCommand::Notify { level, message } => {
                send_notify(host, level, &message);
            }
            UiCommand::ConfirmDisconnect {
                pending,
                reviews,
                connections,
                build_snapshot,
            } => {
                handle_confirm_disconnect(
                    host,
                    &mut panel_view,
                    pending,
                    &reviews,
                    &connections,
                    build_snapshot,
                );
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

fn refresh_view(host: &Host, panel_view: &mut Option<ViewId>, snapshot: &PanelSnapshot) {
    let Some(view) = *panel_view else {
        return;
    };
    let params = UiUpdateParams {
        view,
        content: build_status_view(snapshot),
    };
    if host
        .request::<_, Value>(methods::UI_UPDATE, &params)
        .is_err()
    {
        *panel_view = None;
    }
}

fn close_panel(host: &Host, panel_view: &mut Option<ViewId>) {
    if let Some(view) = panel_view.take() {
        let _ = host.request::<_, Value>(methods::UI_CLOSE, &ViewRef { view });
    }
}

fn handle_open_setup(
    host: &Host,
    panel_view: &mut Option<ViewId>,
    setup_tab: &mut Option<CachedSetupTab>,
    root: String,
    text: String,
) {
    if let Some(cached) = setup_tab.as_ref()
        && cached.text == text
    {
        if host
            .request::<_, Value>(
                methods::TAB_FOCUS,
                &TabFocusParams {
                    tab: cached.tab,
                    block: None,
                },
            )
            .is_ok()
        {
            close_panel(host, panel_view);
            return;
        }
        *setup_tab = None;
    }
    match open_setup_tab(host, root, &text) {
        Ok(tab) => {
            *setup_tab = Some(CachedSetupTab { tab, text });
            close_panel(host, panel_view);
        }
        Err(err) => {
            send_notify(host, Level::Error, &err);
        }
    }
}

fn open_setup_tab(host: &Host, root: String, text: &str) -> Result<TabRef, String> {
    let params = TabOpenParams {
        root,
        title: Some(SETUP_TAB_TITLE.to_owned()),
        focus: true,
        transcript: true,
        chat: false,
        home: false,
        at_start: false,
    };
    let opened: TabOpenResult = host
        .request(methods::TAB_OPEN, &params)
        .map_err(|err| format!("cannot open setup tab: {err}"))?;
    let Some(buffer) = opened.buffer else {
        return Err("setup tab opened without a transcript buffer".to_owned());
    };
    let stream_open = StreamOpenParams {
        buffer,
        at: Position { line: 0, col: 0 },
    };
    let stream: StreamOpenResult = host
        .request(methods::EDITOR_STREAM_OPEN, &stream_open)
        .map_err(|err| format!("cannot open setup stream: {err}"))?;
    if let Err(err) = host.request::<_, Value>(
        methods::EDITOR_STREAM_WRITE,
        &StreamWriteParams {
            stream: stream.stream,
            text: text.to_owned(),
        },
    ) {
        let _ = host.request::<_, Value>(
            methods::EDITOR_STREAM_CLOSE,
            &StreamCloseParams {
                stream: stream.stream,
                cancel: true,
            },
        );
        return Err(format!("cannot write setup guide: {err}"));
    }
    host.request::<_, Value>(
        methods::EDITOR_STREAM_CLOSE,
        &StreamCloseParams {
            stream: stream.stream,
            cancel: false,
        },
    )
    .map_err(|err| format!("cannot finish setup guide: {err}"))?;
    Ok(opened.tab)
}

fn handle_confirm_disconnect(
    host: &Host,
    panel_view: &mut Option<ViewId>,
    pending: usize,
    reviews: &Reviews,
    connections: &Connections,
    build_snapshot: SnapshotBuilder,
) {
    let params = disconnect_question(pending);
    match host.request::<_, UiConfirmResult>(methods::UI_CONFIRM, &params) {
        Ok(res) if res.choice.as_deref() == Some(CONFIRM_DISCONNECT) => {
            reviews.cancel_all();
            let count = connections.disconnect_all();
            refresh_view(host, panel_view, &build_snapshot());
            let msg = if count == 0 {
                format!("cancelled {pending} pending review(s)")
            } else {
                format!(
                    "disconnected {count} active client(s); \
                     cancelled {pending} pending review(s)"
                )
            };
            send_notify(host, Level::Info, &msg);
        }
        Ok(_) => {
            send_notify(host, Level::Info, "disconnect cancelled");
        }
        Err(err) => {
            send_notify(
                host,
                Level::Error,
                &format!("cannot confirm disconnect: {err}"),
            );
        }
    }
}

/// The safe answer comes first and is selected, so `<Enter>` alone cancels
/// nothing. Its letter must not be `j`, `k` or `q`, which Ruvi's dialog keeps.
fn disconnect_question(pending: usize) -> UiConfirmParams {
    let choice = |id: &str, label: &str, shortcut| ConfirmChoice {
        id: id.to_owned(),
        label: label.to_owned(),
        shortcut,
    };
    UiConfirmParams {
        title: "Disconnect MCP clients".to_owned(),
        message: format!(
            "{pending} edit review(s) are still pending. \
             Disconnecting will cancel them. Continue?"
        ),
        choices: vec![
            choice(CONFIRM_KEEP, "Keep connected", Some('c')),
            // Its key is the user's approve key.
            choice(CONFIRM_DISCONNECT, "Disconnect and cancel", None),
        ],
        cancel_id: Some(CONFIRM_KEEP.to_owned()),
        default_id: Some(CONFIRM_KEEP.to_owned()),
        approve_id: Some(CONFIRM_DISCONNECT.to_owned()),
        chat: None,
    }
}

fn send_notify(host: &Host, level: Level, message: &str) {
    let params = MessageParams {
        message: message.to_owned(),
        level,
    };
    if let Err(err) = host.request::<_, Value>(methods::UI_NOTIFY, &params) {
        eprintln!("ruvi-mcp: cannot show a message: {err}");
    }
}

#[cfg(test)]
#[path = "ui_worker_tests.rs"]
mod tests;
