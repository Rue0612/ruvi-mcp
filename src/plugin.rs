//! Plugin mode: Ruvi starts `ruvi-mcp` and talks to it over stdin/stdout.
//! Once initialized, the plugin listens on its Unix socket and serves one
//! MCP session per agent that connects (through `ruvi-mcp connect`).

use std::io;
use std::path::PathBuf;

use rmcp::ServiceExt;
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::net::UnixListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::bridge::{Bridge, Session};
use crate::framing::{read_message, write_message};
use crate::host::{Host, HostError};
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

/// Runs the plugin until Ruvi sends `exit` or closes stdin.
pub async fn run() -> io::Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut out = tokio::io::stdout();
        // `Host::close` queues `null` last, so everything before it is written.
        while let Some(message) = rx.recv().await {
            if message.is_null() {
                break;
            }
            if let Err(err) = write_message(&mut out, &message).await {
                eprintln!("ruvi-mcp: cannot write to Ruvi: {err}");
                break;
            }
        }
    });
    let host = Host::new(tx);
    let mut plugin = Plugin::new(host.clone());
    let mut input = BufReader::new(tokio::io::stdin());
    while let Some(message) = read_message(&mut input).await? {
        if plugin.handle(&message) == Flow::Exit {
            break;
        }
    }
    plugin.stop();
    host.close();
    let _ = writer.await;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    Continue,
    Exit,
}

struct Plugin {
    host: Host,
    reviews: Reviews,
    session: Option<Session>,
    granted: Vec<String>,
    socket: Option<PathBuf>,
    listener: Option<JoinHandle<()>>,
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
                    "add {} to allow in its [[plugin]] entry (:help plugin-api)",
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
        let root = session
            .root
            .clone()
            .unwrap_or_else(|| session.data_dir.clone());
        if let Err(err) = sockets::write_info(&socket, &SocketInfo { root }) {
            sockets::remove(&socket);
            return Err(err);
        }
        let (host, session, reviews) = (self.host.clone(), session.clone(), self.reviews.clone());
        self.listener = Some(tokio::spawn(accept_loop(listener, host, session, reviews)));
        Ok(socket)
    }

    fn stop(&mut self) {
        if let Some(listener) = self.listener.take() {
            listener.abort();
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
        tokio::spawn(async move {
            if let Err(err) = host.request::<_, Value>(methods::UI_NOTIFY, &params).await {
                eprintln!("ruvi-mcp: cannot show a message: {err}");
            }
        });
    }
}

/// Serves every agent that connects, each in its own task.
async fn accept_loop(listener: UnixListener, host: Host, session: Session, reviews: Reviews) {
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(err) => {
                eprintln!("ruvi-mcp: accept failed: {err}");
                continue;
            }
        };
        let bridge = Bridge::new(host.clone(), session.clone(), reviews.clone());
        tokio::spawn(async move {
            match bridge.serve(stream).await {
                Ok(running) => {
                    let _ = running.waiting().await;
                }
                Err(err) => eprintln!("ruvi-mcp: agent connection ended: {err}"),
            }
        });
    }
}

#[cfg(test)]
#[path = "plugin_tests.rs"]
mod tests;
