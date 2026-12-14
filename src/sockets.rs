//! Where the bridge listens and how `ruvi-mcp connect` finds it.
//!
//! Every running bridge (one per Ruvi instance) creates
//! `<dataDir>/sockets/<id>.sock` and, next to it, `<id>.json` naming the
//! project root. The directory is mode 0700, so only the same user can
//! connect. The relay picks the bridge whose project contains its working
//! directory.

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Directory, inside the plugin's data directory, that holds the sockets.
pub const SOCKETS_DIR: &str = "sockets";
/// Mode of the sockets directory: owner only.
pub const SOCKETS_DIR_MODE: u32 = 0o700;
const SOCKET_EXT: &str = "sock";
const INFO_EXT: &str = "json";

/// What `<id>.json` records about one bridge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocketInfo {
    /// The project root of the Ruvi instance behind the socket.
    pub root: PathBuf,
}

/// The sockets directory, created with mode 0700 if needed.
pub fn sockets_dir(data_dir: &Path) -> io::Result<PathBuf> {
    let dir = data_dir.join(SOCKETS_DIR);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(SOCKETS_DIR_MODE)
        .create(&dir)?;
    // An older directory may have been created with another mode.
    fs::set_permissions(&dir, fs::Permissions::from_mode(SOCKETS_DIR_MODE))?;
    Ok(dir)
}

/// A new, unique socket path in `dir` (by the current time in nanoseconds;
/// process ids repeat inside the sandbox's own PID namespace).
#[must_use]
pub fn new_socket_path(dir: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    dir.join(format!("{nanos}.{SOCKET_EXT}"))
}

/// The info file that goes with `socket`.
#[must_use]
pub fn info_path(socket: &Path) -> PathBuf {
    socket.with_extension(INFO_EXT)
}

/// Writes the info file of `socket`.
pub fn write_info(socket: &Path, info: &SocketInfo) -> io::Result<()> {
    fs::write(info_path(socket), serde_json::to_vec(info)?)
}

/// Removes `socket` and its info file; missing files are fine.
pub fn remove(socket: &Path) {
    for path in [socket.to_path_buf(), info_path(socket)] {
        if let Err(err) = fs::remove_file(&path)
            && err.kind() != io::ErrorKind::NotFound
        {
            eprintln!("ruvi-mcp: cannot remove {}: {err}", path.display());
        }
    }
}

/// Removes sockets in `dir` that nobody listens on any more (left by a
/// bridge that crashed).
pub fn remove_stale(dir: &Path) {
    for socket in sockets_in(dir) {
        if UnixStream::connect(&socket).is_err() {
            remove(&socket);
        }
    }
}

fn sockets_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == SOCKET_EXT))
        .collect()
}

/// Sockets whose project contains `cwd`, best first: the deepest project
/// root, then the newest socket. Sockets without a readable info file are
/// skipped.
#[must_use]
pub fn candidates(dir: &Path, cwd: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(usize, SystemTime, PathBuf)> = sockets_in(dir)
        .into_iter()
        .filter_map(|socket| {
            let info: SocketInfo =
                serde_json::from_slice(&fs::read(info_path(&socket)).ok()?).ok()?;
            if !cwd.starts_with(&info.root) {
                return None;
            }
            let modified = fs::metadata(&socket)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            Some((info.root.components().count(), modified, socket))
        })
        .collect();
    found.sort_by_key(|&(depth, modified, _)| std::cmp::Reverse((depth, modified)));
    found.into_iter().map(|(_, _, socket)| socket).collect()
}

#[cfg(test)]
#[path = "sockets_tests.rs"]
mod tests;
