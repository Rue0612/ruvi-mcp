//! Plugin mode: Ruvi starts `ruvi-mcp` and talks to it over stdin/stdout.
//! Once initialized, the plugin listens on its Unix socket and serves one
//! MCP session per agent that connects (through `ruvi-mcp connect`).

use std::io::{self, BufReader};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use ruvi_plugin_sdk::framing::{read_message, write_message};
use ruvi_plugin_sdk::host::{Host, HostError};
use ruvi_plugin_sdk::protocol::{
    Capability, CommandRunParams, INVALID_PARAMS, InitializeParams, Level, METHOD_NOT_FOUND,
    MessageParams, PROTOCOL_VERSION, ReviewResolvedParams, UiKeyParams, ViewRef, methods,
};
use serde_json::{Value, json};

use crate::bridge::Session;
use crate::connections::Connections;
use crate::listener::{self, ListenerHandle};
use crate::panel::{BridgeState, PanelSnapshot, UiWorker, actions, build_setup_transcript};
use crate::reviews::Reviews;
use crate::sockets;
use crate::ui_worker::{PanelMeta, SnapshotSource, missing_grants_for};

/// Primary Ex command name declared in `ruvi-plugin.toml`.
const COMMAND_NAME: &str = "Mcp";
/// Shortcut Ex command name for opening the copyable setup tab.
const SETUP_COMMAND_NAME: &str = "McpSetup";
/// Grants this plugin needs, as named in the `[plugin.ruvi-mcp]` `allow` list.
pub(crate) const REQUIRED_GRANTS: &[Capability] = &[
    Capability::Ui,
    Capability::EditorRead,
    Capability::ProjectRead,
    Capability::Review,
    Capability::ListenLocal,
];
/// Bounded queue capacity for outgoing JSON-RPC messages to Ruvi.
const HOST_CHANNEL_CAPACITY: usize = 256;

/// Runs the plugin until Ruvi sends `exit` or closes stdin.
pub fn run() -> io::Result<()> {
    let (tx, rx) = mpsc::sync_channel::<Value>(HOST_CHANNEL_CAPACITY);
    let writer = thread::spawn(move || {
        let mut out = io::stdout().lock();
        // `Host::close` queues `null` last, so everything before it is written.
        while let Ok(message) = rx.recv() {
            if message.is_null() {
                break;
            }
            if let Err(err) = write_message(&mut out, &message) {
                eprintln!("ruvi-mcp: cannot write to Ruvi: {err}");
                break;
            }
        }
    });
    let host = Host::new(tx);
    let mut plugin = Plugin::new(host.clone());
    let mut input = BufReader::new(io::stdin().lock());
    while let Some(message) = read_message(&mut input)? {
        if plugin.handle(&message) == Flow::Exit {
            break;
        }
    }
    plugin.shutdown_all();
    host.close();
    drop(host);
    let _ = writer.join();
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    Continue,
    Exit,
}

struct Plugin {
    host: Host,
    ui: UiWorker,
    reviews: Reviews,
    connections: Connections,
    source: SnapshotSource,
    session: Option<Session>,
    granted: Vec<Capability>,
    socket: Option<PathBuf>,
    listener: Option<ListenerHandle>,
}

impl Plugin {
    fn new(host: Host) -> Self {
        let ui = UiWorker::spawn(host.clone());
        let reviews = Reviews::default();
        let connections = Connections::new();
        let source = SnapshotSource {
            state: Arc::new(Mutex::new(BridgeState::Starting)),
            meta: Arc::new(Mutex::new(PanelMeta::default())),
            connections: connections.clone(),
            reviews: reviews.clone(),
            exe_path: current_exe_path().into(),
        };
        let hook_source = source.clone();
        let hook_ui = ui.clone();
        let refresh: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            hook_ui.refresh_if_open(hook_source.snapshot());
        });
        connections.set_on_change(Arc::clone(&refresh));
        reviews.set_on_change(refresh);
        Self {
            host,
            ui,
            reviews,
            connections,
            source,
            session: None,
            granted: Vec::new(),
            socket: None,
            listener: None,
        }
    }

    fn handle(&mut self, message: &Value) -> Flow {
        let Some(method) = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            self.host.complete(message);
            return Flow::Continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match message.get("id").cloned() {
            Some(id) => {
                let result = self.request(&method, params);
                self.host.respond(&id, result);
                Flow::Continue
            }
            None => self.notification(&method, params),
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, HostError> {
        match method {
            methods::INITIALIZE => {
                let params: InitializeParams =
                    serde_json::from_value(params).map_err(|err| HostError {
                        code: INVALID_PARAMS,
                        message: err.to_string(),
                    })?;
                self.initialize(params);
                Ok(json!({ "protocolVersion": PROTOCOL_VERSION, "subscribe": [] }))
            }
            methods::SHUTDOWN => {
                self.shutdown_all();
                Ok(Value::Null)
            }
            methods::COMMAND_RUN => {
                let run: CommandRunParams =
                    serde_json::from_value(params).map_err(|err| HostError {
                        code: INVALID_PARAMS,
                        message: err.to_string(),
                    })?;
                self.run_command(&run);
                Ok(Value::Null)
            }
            _ => Err(HostError {
                code: METHOD_NOT_FOUND,
                message: format!("unknown method {method}"),
            }),
        }
    }

    fn notification(&mut self, method: &str, params: Value) -> Flow {
        match method {
            methods::INITIALIZED => self.start_on_init(),
            methods::EXIT => return Flow::Exit,
            methods::UI_KEY => match serde_json::from_value::<UiKeyParams>(params) {
                Ok(key) => self.handle_panel_action(&key.action),
                Err(err) => eprintln!("ruvi-mcp: bad ui/key: {err}"),
            },
            methods::UI_CLOSED => match serde_json::from_value::<ViewRef>(params) {
                Ok(closed) => self.ui.note_closed(closed.view),
                Err(err) => eprintln!("ruvi-mcp: bad ui/closed: {err}"),
            },
            methods::REVIEW_RESOLVED => {
                match serde_json::from_value::<ReviewResolvedParams>(params) {
                    Ok(resolved) => self.reviews.resolve(resolved),
                    Err(err) => eprintln!("ruvi-mcp: bad review/resolved: {err}"),
                }
            }
            _ => {}
        }
        Flow::Continue
    }

    fn initialize(&mut self, params: InitializeParams) {
        if params.protocol_version != PROTOCOL_VERSION {
            eprintln!(
                "ruvi-mcp: Ruvi speaks plugin protocol {}, this plugin {PROTOCOL_VERSION}",
                params.protocol_version
            );
        }
        let missing_grants = missing_grants_for(&params.granted);
        let root_is_fallback = params.root.is_none();
        let bound_root = params
            .root
            .clone()
            .unwrap_or_else(|| params.data_dir.clone());
        *self
            .source
            .meta
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = PanelMeta {
            missing_grants,
            root: Some(bound_root),
            root_is_fallback,
        };
        self.granted = params.granted;
        self.session = Some(Session {
            root: params.root,
            data_dir: params.data_dir,
        });
    }

    fn run_command(&mut self, run: &CommandRunParams) {
        if run.name == SETUP_COMMAND_NAME {
            self.open_setup_tab();
            return;
        }
        if run.name != COMMAND_NAME {
            self.tell_user(Level::Error, &format!("unknown command :{}", run.name));
            return;
        }
        let subcommand = run.args.trim();
        // Commands are typed in any case (Ruvi decision 0055).
        match subcommand.to_ascii_lowercase().as_str() {
            "" | "status" => self.open_status_panel(),
            "setup" => self.open_setup_tab(),
            "start" => self.start_and_notify(),
            "stop" => self.stop_and_notify(),
            "disconnect" => self.disconnect_and_notify(),
            _ => {
                self.tell_user(
                    Level::Error,
                    &format!(
                        "unknown subcommand `{subcommand}` (expected: status, setup, start, stop, disconnect)"
                    ),
                );
            }
        }
    }

    fn handle_panel_action(&mut self, action: &str) {
        match action {
            actions::SETUP => self.open_setup_tab(),
            actions::START => self.start_and_notify(),
            actions::STOP => self.stop_and_notify(),
            actions::DISCONNECT => self.disconnect_and_notify(),
            _ => {}
        }
    }

    fn start_and_notify(&mut self) {
        let message = self.start_listener(false);
        let level = if matches!(self.bridge_state(), BridgeState::Error(_)) {
            Level::Error
        } else {
            Level::Info
        };
        self.tell_user(level, &message);
    }

    fn stop_and_notify(&mut self) {
        let stopped = self.stop_listener();
        let msg = if stopped {
            "listener stopped"
        } else {
            "listener is already stopped"
        };
        self.tell_user(Level::Info, msg);
    }

    fn disconnect_and_notify(&mut self) {
        let pending = self.reviews.pending_count();
        if pending > 0 && self.has_ui_grant() {
            let source = self.source.clone();
            self.ui.confirm_disconnect(
                pending,
                self.reviews.clone(),
                self.connections.clone(),
                move || source.snapshot(),
            );
            return;
        }
        let count = self.disconnect_clients();
        let msg = if count == 0 {
            "no active clients to disconnect".to_owned()
        } else {
            format!("disconnected {count} active client(s)")
        };
        self.tell_user(Level::Info, &msg);
    }

    fn open_status_panel(&self) {
        let snapshot = self.snapshot();
        if !self.has_ui_grant() {
            self.log(Level::Info, &snapshot.summary());
            return;
        }
        self.ui.open_or_update(snapshot);
    }

    fn open_setup_tab(&self) {
        let snapshot = self.snapshot();
        if !self.has_ui_grant() {
            self.log(
                Level::Warn,
                "cannot open setup tab: `ui` grant is not allowed",
            );
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let root = session
            .root
            .as_ref()
            .unwrap_or(&session.data_dir)
            .display()
            .to_string();
        let text = build_setup_transcript(&snapshot);
        self.ui.open_setup(root, text);
    }

    /// Starts listening once Ruvi finishes initialization.
    fn start_on_init(&mut self) {
        let missing = missing_grants_for(&self.granted);
        if !missing.is_empty() {
            self.tell_user(
                Level::Warn,
                &format!(
                    "add {} to allow in [plugin.ruvi-mcp] (:help plugin-api)",
                    missing.join(", ")
                ),
            );
        }
        let message = self.start_listener(true);
        if matches!(self.bridge_state(), BridgeState::Error(_))
            && self.granted.contains(&Capability::ListenLocal)
        {
            self.tell_user(Level::Error, &message);
        }
    }

    /// Starts or retries the Unix socket listener. Returns a human-readable
    /// status message describing the outcome.
    fn start_listener(&mut self, is_init: bool) -> String {
        if let Some(socket) = self.socket.as_ref()
            && self.listener.is_some()
        {
            return format!("already listening on {}", socket.display());
        }
        let Some(session) = self.session.clone() else {
            let msg = "not initialized yet".to_owned();
            self.set_state(BridgeState::Error(msg.clone()));
            return msg;
        };
        if !self.granted.contains(&Capability::ListenLocal) {
            let msg = format!(
                "not listening: {} is not allowed",
                Capability::ListenLocal.name()
            );
            self.set_state(BridgeState::Error(msg.clone()));
            return msg;
        }
        match listener::start_listener(
            self.host.clone(),
            &session,
            self.reviews.clone(),
            self.connections.clone(),
        ) {
            Ok((socket, handle)) => {
                let msg = format!("listening on {}", socket.display());
                self.listener = Some(handle);
                self.socket = Some(socket.clone());
                self.set_state(BridgeState::Listening(socket));
                msg
            }
            Err(msg) => {
                self.set_state(BridgeState::Error(msg.clone()));
                if !is_init {
                    self.refresh_panel();
                }
                msg
            }
        }
    }

    /// Stops the listener and removes the socket file, returning `true` if a
    /// listener was running.
    fn stop_listener(&mut self) -> bool {
        let was_running = self.listener.is_some() || self.socket.is_some();
        if let Some(listener) = self.listener.take() {
            listener.stop(self.socket.as_deref());
        }
        if let Some(socket) = self.socket.take() {
            sockets::remove(&socket);
        }
        self.set_state(BridgeState::Stopped);
        was_running
    }

    /// Closes every active MCP agent connection and cancels pending reviews.
    fn disconnect_clients(&mut self) -> usize {
        self.reviews.cancel_all();
        let count = self.connections.disconnect_all();
        if count == 0 {
            self.refresh_panel();
        }
        count
    }

    /// Stops the listener and disconnects every active client during shutdown.
    fn shutdown_all(&mut self) {
        self.reviews.cancel_all();
        let _ = self.connections.disconnect_all();
        let _ = self.stop_listener();
    }

    fn has_ui_grant(&self) -> bool {
        self.granted.contains(&Capability::Ui)
    }

    fn bridge_state(&self) -> BridgeState {
        self.source
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_state(&self, new_state: BridgeState) {
        *self
            .source
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = new_state;
        self.refresh_panel();
    }

    fn snapshot(&self) -> PanelSnapshot {
        self.source.snapshot()
    }

    fn refresh_panel(&self) {
        if self.has_ui_grant() {
            self.ui.refresh_if_open(self.snapshot());
        }
    }

    fn log(&self, level: Level, message: &str) {
        self.host.notify(
            methods::LOG,
            &MessageParams {
                message: message.to_owned(),
                level,
            },
        );
    }

    /// Shows `message` in Ruvi, or logs it when the plugin may not.
    fn tell_user(&self, level: Level, message: &str) {
        if !self.has_ui_grant() {
            self.log(level, message);
            return;
        }
        self.ui.notify(level, message);
    }
}

fn current_exe_path() -> String {
    std::env::current_exe().map_or_else(|_| "ruvi-mcp".to_owned(), |p| p.display().to_string())
}

#[cfg(test)]
#[path = "plugin_tests.rs"]
mod tests;
