//! Unix socket listener and per-connection accept loop for the MCP bridge.

use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use ruvi_plugin_sdk::host::Host;

use crate::bridge::{Bridge, Session};
use crate::connections::Connections;
use crate::peer::PeerCheck;
use crate::reviews::Reviews;
use crate::sockets::{self, SocketInfo};

/// Maximum number of concurrent MCP agent connections served by one bridge.
pub const MAX_MCP_CONNECTIONS: usize = 16;
/// Maximum attempts to allocate a non-colliding socket filename.
const MAX_BIND_ATTEMPTS: u32 = 8;

/// Running background socket listener thread and stop signal.
pub struct ListenerHandle {
    stop_flag: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl ListenerHandle {
    /// Signals the accept loop to stop, wakes `accept()`, and joins the thread.
    pub fn stop(self, socket: Option<&Path>) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(socket) = socket {
            // Wake the blocking `accept()` immediately without polling.
            let _ = UnixStream::connect(socket);
        }
        let _ = self.thread.join();
    }
}

/// Shared state passed to [`accept_loop`].
pub struct AcceptContext {
    pub peers: PeerCheck,
    pub stop_flag: Arc<AtomicBool>,
    pub host: Host,
    pub session: Session,
    pub reviews: Reviews,
    pub connections: Connections,
}

/// Prepares the sockets directory, binds a compact unique socket, writes its
/// metadata file, and spawns the background [`accept_loop`].
pub fn start_listener(
    host: Host,
    session: &Session,
    reviews: Reviews,
    connections: Connections,
) -> Result<(PathBuf, ListenerHandle), String> {
    let dir = sockets::sockets_dir(&session.data_dir)
        .map_err(|err| format!("cannot prepare sockets directory: {err}"))?;
    sockets::remove_stale(&dir);
    let (socket, listener) = bind_unique_socket(&dir)?;
    let peers = match harden_socket(&socket).and_then(PeerCheck::new) {
        Ok(peers) => peers,
        Err(err) => {
            sockets::remove(&socket);
            return Err(format!("cannot secure socket: {err}"));
        }
    };
    let root = session
        .root
        .clone()
        .unwrap_or_else(|| session.data_dir.clone());
    if let Err(err) = sockets::write_info(&socket, &SocketInfo { root }) {
        sockets::remove(&socket);
        return Err(format!("cannot write socket metadata: {err}"));
    }
    let stop_flag = Arc::new(AtomicBool::new(false));
    let ctx = AcceptContext {
        peers,
        stop_flag: Arc::clone(&stop_flag),
        host,
        session: session.clone(),
        reviews,
        connections,
    };
    let thread = thread::spawn(move || {
        accept_loop(&listener, &ctx);
    });
    Ok((socket, ListenerHandle { stop_flag, thread }))
}

fn bind_unique_socket(dir: &Path) -> Result<(PathBuf, UnixListener), String> {
    let mut last_err = String::new();
    for _ in 0..MAX_BIND_ATTEMPTS {
        let socket = sockets::new_socket_path(dir);
        match UnixListener::bind(&socket) {
            Ok(listener) => return Ok((socket, listener)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                last_err = sockets::format_bind_error(&socket, &err);
            }
            Err(err) => return Err(sockets::format_bind_error(&socket, &err)),
        }
    }
    Err(last_err)
}

/// Leaves the socket to its owner alone and returns the owner's uid.
pub fn harden_socket(socket: &Path) -> io::Result<u32> {
    fs::set_permissions(socket, fs::Permissions::from_mode(sockets::SOCKET_MODE))?;
    Ok(fs::metadata(socket)?.uid())
}

/// Serves every same-user agent that connects, up to [`MAX_MCP_CONNECTIONS`]
/// concurrent sessions, each in its own OS thread.
pub fn accept_loop(listener: &UnixListener, ctx: &AcceptContext) {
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
        let stream = match ctx.peers.verify(stream) {
            Ok(stream) => stream,
            Err(err) => {
                eprintln!("ruvi-mcp: connection refused: {err}");
                continue;
            }
        };
        let Ok(handle) = stream.try_clone() else {
            eprintln!("ruvi-mcp: cannot clone accepted socket stream");
            continue;
        };
        let Some(conn_id) = ctx.connections.try_register(handle, MAX_MCP_CONNECTIONS) else {
            eprintln!("ruvi-mcp: rejecting connection: at limit of {MAX_MCP_CONNECTIONS} clients");
            continue;
        };
        let connections_for_label = ctx.connections.clone();
        let bridge = Bridge::new(ctx.host.clone(), ctx.session.clone(), ctx.reviews.clone())
            .with_on_approve(Arc::new(move |label| {
                connections_for_label.set_client_label(conn_id, label);
            }));
        let connections = ctx.connections.clone();
        thread::spawn(move || {
            if let Err(err) = bridge.serve(stream) {
                eprintln!("ruvi-mcp: agent connection ended: {err}");
            }
            connections.remove(conn_id);
        });
    }
}
