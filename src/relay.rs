//! `ruvi-mcp connect`: what an agent launches as its MCP server. It finds the
//! bridge of the Ruvi instance for the current project and copies bytes
//! between its own stdin/stdout and the bridge's socket.

use std::env;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::thread;

use ruvi_plugin_sdk::unix_socket;

use crate::sockets;

/// Environment variable naming the socket to use, instead of searching.
pub const SOCKET_ENV: &str = "RUVI_MCP_SOCKET";
/// Command-line flag naming the socket to use; wins over [`SOCKET_ENV`].
pub const SOCKET_FLAG: &str = "--socket";
/// The plugin's name in Ruvi, which names its data directory.
pub const PLUGIN_NAME: &str = "ruvi-mcp";
/// Ruvi's data directory below the XDG data home.
const RUVI_DATA_SUBDIR: &str = "ruvi";
/// Plugin data directories below Ruvi's data directory.
const PLUGIN_DATA_SUBDIR: &str = "plugin-data";
/// XDG data home when `$XDG_DATA_HOME` is unset, below `$HOME`.
const DEFAULT_DATA_HOME: &str = ".local/share";
/// Buffer size used when relaying bytes between agent stdio and the Unix socket.
const RELAY_BUF_LEN: usize = 8 * 1024;

/// Connects and relays until either side closes.
pub fn run(args: &[String]) -> Result<(), String> {
    let mut from_bridge = connect(args)?;
    let mut to_bridge = from_bridge
        .try_clone()
        .map_err(|err| format!("cannot clone socket: {err}"))?;
    thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        let _ = relay_stream(&mut stdin, &mut to_bridge);
        // The agent closed its side: let the bridge see the end of input.
        let _ = to_bridge.shutdown(Shutdown::Write);
    });
    let mut stdout = io::stdout().lock();
    relay_stream(&mut from_bridge, &mut stdout).map_err(|err| format!("relay failed: {err}"))?;
    Ok(())
}

/// Copies bytes from `reader` to `writer`, flushing every chunk immediately
/// so interactive JSON-RPC frames are never stalled by buffered stdio or
/// Linux `io::copy` kernel-copy specializations.
fn relay_stream<R: io::Read, W: io::Write>(reader: &mut R, writer: &mut W) -> io::Result<()> {
    let mut buf = [0u8; RELAY_BUF_LEN];
    loop {
        let read = match reader.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        writer.write_all(&buf[..read])?;
        writer.flush()?;
    }
}

fn connect(args: &[String]) -> Result<UnixStream, String> {
    if let Some(socket) = explicit_socket(args, env::var_os(SOCKET_ENV).map(PathBuf::from))? {
        return unix_socket::connect(&socket)
            .map_err(|err| format!("cannot connect to {}: {err}", socket.display()));
    }
    let cwd = env::current_dir().map_err(|err| format!("no working directory: {err}"))?;
    let cwd = cwd.canonicalize().unwrap_or(cwd);
    let dir = data_dir()?.join(sockets::SOCKETS_DIR);
    for socket in sockets::candidates(&dir, &cwd) {
        if let Ok(stream) = unix_socket::connect(&socket) {
            return Ok(stream);
        }
    }
    Err(format!(
        "no running Ruvi MCP bridge for {}. Open the project in Ruvi and run :mcp \
         (the plugin needs listen-local in its allow list), or name a socket with {SOCKET_FLAG} or {SOCKET_ENV}.",
        cwd.display()
    ))
}

/// The socket named by `--socket PATH`, else by the environment.
pub fn explicit_socket(
    args: &[String],
    from_env: Option<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    match args.iter().position(|arg| arg == SOCKET_FLAG) {
        Some(i) => args
            .get(i + 1)
            .map(|path| Some(PathBuf::from(path)))
            .ok_or_else(|| format!("{SOCKET_FLAG} needs a path")),
        None => Ok(from_env.filter(|path| !path.as_os_str().is_empty())),
    }
}

/// The plugin's data directory, as Ruvi computes it outside the sandbox:
/// `$XDG_DATA_HOME/ruvi/plugin-data/ruvi-mcp`.
fn data_dir() -> Result<PathBuf, String> {
    let data_home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    let home = env::var_os("HOME").map(PathBuf::from);
    plugin_data_dir(data_home.as_deref(), home.as_deref())
        .ok_or_else(|| "neither XDG_DATA_HOME nor HOME is set".into())
}

/// [`data_dir`] from explicit values, for tests.
#[must_use]
pub fn plugin_data_dir(data_home: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    let base = match data_home {
        Some(dir) => dir.to_path_buf(),
        None => home?.join(DEFAULT_DATA_HOME),
    };
    Some(
        base.join(RUVI_DATA_SUBDIR)
            .join(PLUGIN_DATA_SUBDIR)
            .join(PLUGIN_NAME),
    )
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
