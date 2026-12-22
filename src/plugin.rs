//! Plugin mode: Ruvi starts `ruvi-mcp` and talks to it over stdin/stdout.
//! Once initialized, the plugin listens on its Unix socket and serves one
//! MCP session per agent that connects (through `ruvi-mcp connect`).

use std::fs;
use std::io::{self, BufReader};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use serde_json::{Value, json};

use crate::approvals::Approvals;
use crate::bridge::{Bridge, Session};
use crate::framing::{read_message, write_message};
use crate::host::{Host, HostError};
use crate::peer;
use crate::protocol::{
    CommandRunParams, InitializeParams, METHOD_NOT_FOUND, NotifyParams, PROTOCOL_VERSION,
    REQUIRED_GRANTS, ReviewResolved, methods,
};
use crate::reviews::Reviews;
use crate::sockets::{self, SocketInfo};

/// The grant that lets the plugin create its socket.
const LISTEN_GRANT: &str = "listen-local";
/// The grant `ui/notify` needs; without it, messages go to Ruvi's log.
const UI_GRANT: &str = "ui";
/// Bounded queue capacity for outgoing JSON-RPC messages to Ruvi.
const HOST_CHANNEL_CAPACITY: usize = 256;
/// Maximum number of concurrent MCP agent connections served by one bridge.
const MAX_MCP_CONNECTIONS: usize = 16;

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
    plugin.stop();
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

struct ListenerHandle {
    stop_flag: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

struct Plugin {
    host: Host,
    reviews: Reviews,
    session: Option<Session>,
    granted: Vec<String>,
    socket: Option<PathBuf>,
    listener: Option<ListenerHandle>,
    status: String,
}

impl Plugin {
    fn new(host: Host) -> Self {
        Self {
            host,
            reviews: Reviews::default(),
            session: None,
            granted: Vec::new(),
            socket: None,
            listener: None,
            status: "not initialized yet".to_owned(),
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
                        code: crate::protocol::INVALID_PARAMS,
                        message: err.to_string(),
                    })?;
                self.initialize(params);
                Ok(json!({ "protocolVersion": PROTOCOL_VERSION, "subscribe": [] }))
            }
            methods::SHUTDOWN => {
                self.stop();
                Ok(Value::Null)
            }
            methods::COMMAND_RUN => {
                if let Ok(run) = serde_json::from_value::<CommandRunParams>(params) {
                    self.tell_user("info", &format!(":{}: {}", run.name, self.status));
                }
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
            methods::INITIALIZED => self.start(),
            methods::EXIT => return Flow::Exit,
            methods::REVIEW_RESOLVED => match serde_json::from_value::<ReviewResolved>(params) {
                Ok(resolved) => self.reviews.resolve(resolved),
                Err(err) => eprintln!("ruvi-mcp: bad review/resolved: {err}"),
            },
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
        self.granted = params.granted;
        self.session = Some(Session {
            root: params.root,
            data_dir: params.data_dir,
        });
    }

    /// Starts listening, once Ruvi may be called.
    fn start(&mut self) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let missing: Vec<&str> = REQUIRED_GRANTS
            .iter()
            .copied()
            .filter(|g| !self.granted.iter().any(|have| have == g))
            .collect();
        if !missing.is_empty() {
            self.tell_user(
                "warn",
                &format!(
                    "add {} to allow in [plugin.ruvi-mcp] (:help plugin-api)",
                    missing.join(", ")
                ),
            );
        }
        if missing.contains(&LISTEN_GRANT) {
            self.status = format!("not listening: {LISTEN_GRANT} is not allowed");
            return;
        }
        match self.listen(&session) {
            Ok(socket) => {
                let exe = std::env::current_exe()
                    .map_or_else(|_| "ruvi-mcp".into(), |p| p.display().to_string());
                self.status = format!(
                    "listening on {}. Register it once with: claude mcp add ruvi -- {exe} connect",
                    socket.display()
                );
                self.socket = Some(socket);
            }
            Err(err) => {
                self.status = format!("cannot listen: {err}");
                self.tell_user("error", &self.status.clone());
            }
        }
    }

    fn listen(&mut self, session: &Session) -> io::Result<PathBuf> {
        let dir = sockets::sockets_dir(&session.data_dir)?;
        sockets::remove_stale(&dir);
        let socket = sockets::new_socket_path(&dir);
        let listener = UnixListener::bind(&socket)?;
        let expected_uid = match harden_socket(&socket) {
            Ok(uid) => uid,
            Err(err) => {
                sockets::remove(&socket);
                return Err(err);
            }
        };
        let root = session
            .root
            .clone()
            .unwrap_or_else(|| session.data_dir.clone());
        if let Err(err) = sockets::write_info(&socket, &SocketInfo { root }) {
            sockets::remove(&socket);
            return Err(err);
        }
        let approvals = Approvals::new(&session.data_dir);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let ctx = AcceptContext {
            expected_uid,
            stop_flag: Arc::clone(&stop_flag),
            host: self.host.clone(),
            session: session.clone(),
            reviews: self.reviews.clone(),
            approvals,
        };
        let thread = thread::spawn(move || {
            accept_loop(&listener, &ctx);
        });
        self.listener = Some(ListenerHandle { stop_flag, thread });
        Ok(socket)
    }

    fn stop(&mut self) {
        self.reviews.cancel_all();
        if let Some(listener) = self.listener.take() {
            listener.stop_flag.store(true, Ordering::Release);
            if let Some(socket) = self.socket.as_ref() {
                // Wake the blocking `accept()` immediately without polling.
                let _ = UnixStream::connect(socket);
            }
            let _ = listener.thread.join();
        }
        if let Some(socket) = self.socket.take() {
            sockets::remove(&socket);
        }
    }

    /// Shows `message` in Ruvi, or logs it when the plugin may not.
    fn tell_user(&self, level: &str, message: &str) {
        if !self.granted.iter().any(|g| g == UI_GRANT) {
            self.host
                .notify(methods::LOG, &json!({ "message": message, "level": level }));
            return;
        }
        let host = self.host.clone();
        let params = NotifyParams {
            message: message.to_owned(),
            level: level.to_owned(),
        };
        thread::spawn(move || {
            if let Err(err) = host.request::<_, Value>(methods::UI_NOTIFY, &params) {
                eprintln!("ruvi-mcp: cannot show a message: {err}");
            }
        });
    }
}

struct AcceptContext {
    expected_uid: u32,
    stop_flag: Arc<AtomicBool>,
    host: Host,
    session: Session,
    reviews: Reviews,
    approvals: Approvals,
}

fn harden_socket(socket: &Path) -> io::Result<u32> {
    fs::set_permissions(socket, fs::Permissions::from_mode(sockets::SOCKET_MODE))?;
    Ok(fs::metadata(socket)?.uid())
}

/// Serves every same-user agent that connects, up to [`MAX_MCP_CONNECTIONS`]
/// concurrent sessions, each in its own OS thread.
fn accept_loop(listener: &UnixListener, ctx: &AcceptContext) {
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(err) => {
                if ctx.stop_flag.load(Ordering::Acquire) {
                    break;
                }
                eprintln!("ruvi-mcp: accept failed: {err}");
                continue;
            }
        };
        if ctx.stop_flag.load(Ordering::Acquire) {
            break;
        }
        let creds = match peer::verify_peer(&stream, ctx.expected_uid) {
            Ok(creds) => creds,
            Err(err) => {
                eprintln!("ruvi-mcp: {err}");
                continue;
            }
        };
        if !try_acquire_connection(&active, MAX_MCP_CONNECTIONS) {
            eprintln!("ruvi-mcp: rejecting connection: at limit of {MAX_MCP_CONNECTIONS} clients");
            continue;
        }
        let (host, session, reviews, approvals, active) = (
            ctx.host.clone(),
            ctx.session.clone(),
            ctx.reviews.clone(),
            ctx.approvals.clone(),
            Arc::clone(&active),
        );
        thread::spawn(move || {
            let mut bridge = Bridge::for_peer(host, session, reviews, approvals, creds);
            if let Err(err) = bridge.serve(stream) {
                eprintln!("ruvi-mcp: agent connection ended: {err}");
            }
            active.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

fn try_acquire_connection(active: &AtomicUsize, limit: usize) -> bool {
    let mut current = active.load(Ordering::Acquire);
    loop {
        if current >= limit {
            return false;
        }
        match active.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(observed) => current = observed,
        }
    }
}

#[cfg(test)]
#[path = "plugin_tests.rs"]
mod tests;
