//! `ruvi-mcp connect`: what an agent launches as its MCP server. It finds the
//! bridge of the Ruvi instance for the current project and copies bytes
//! between its own stdin/stdout and the bridge's socket.

use std::env;
use std::path::{Path, PathBuf};

use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;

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

/// Connects and relays until either side closes.
pub async fn run(args: &[String]) -> Result<(), String> {
    let stream = connect(args).await?;
    let (mut from_bridge, mut to_bridge) = stream.into_split();
    tokio::spawn(async move {
        let mut stdin = tokio::io::stdin();
        let _ = tokio::io::copy(&mut stdin, &mut to_bridge).await;
        // The agent closed its side: let the bridge see the end of input.
        let _ = to_bridge.shutdown().await;
    });
    let mut stdout = tokio::io::stdout();
    tokio::io::copy(&mut from_bridge, &mut stdout)
        .await
        .map_err(|err| format!("relay failed: {err}"))?;
    Ok(())
}

async fn connect(args: &[String]) -> Result<UnixStream, String> {
    if let Some(socket) = explicit_socket(args, env::var_os(SOCKET_ENV).map(PathBuf::from))? {
        return UnixStream::connect(&socket)
            .await
            .map_err(|err| format!("cannot connect to {}: {err}", socket.display()));
    }
    let cwd = env::current_dir().map_err(|err| format!("no working directory: {err}"))?;
    let cwd = cwd.canonicalize().unwrap_or(cwd);
    let dir = data_dir()?.join(sockets::SOCKETS_DIR);
    for socket in sockets::candidates(&dir, &cwd) {
        if let Ok(stream) = UnixStream::connect(&socket).await {
            return Ok(stream);
        }
    }
    Err(format!(
        "no running Ruvi MCP bridge for {}. Open the project in Ruvi and run :Mcp \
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
