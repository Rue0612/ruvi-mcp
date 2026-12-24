//! Where the bridge listens and how `ruvi-mcp connect` finds it.
//!
//! Every running bridge (one per Ruvi instance) creates
//! `<dataDir>/sockets/<id>.sock` and, next to it, `<id>.json` naming the
//! project root. The directory is mode 0700, so only the same user can
//! connect. The relay picks the bridge whose project contains its working
//! directory.

use std::collections::hash_map::RandomState;
use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Directory, inside the plugin's data directory, that holds the sockets.
pub const SOCKETS_DIR: &str = "sockets";
/// Mode of the sockets directory: owner only.
pub const SOCKETS_DIR_MODE: u32 = 0o700;
/// Mode of the Unix socket file: owner only.
pub const SOCKET_MODE: u32 = 0o600;
/// Mode of private metadata and state files: owner only.
pub const PRIVATE_FILE_MODE: u32 = 0o600;
const SOCKET_EXT: &str = "sock";
const INFO_EXT: &str = "json";
const MAX_TEMP_ATTEMPTS: u32 = 16;
/// Length of the compact base36 socket identifier (`8` chars = ~41 bits of entropy).
const COMPACT_ID_LEN: usize = 8;
/// Base36 alphabet for compact, filesystem-safe socket identifiers.
const BASE36: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
/// OS `sun_path` buffer length (including trailing NUL byte).
#[cfg(target_os = "macos")]
pub const MAX_SOCKET_PATH_BYTES: usize = 104;
/// OS `sun_path` buffer length (including trailing NUL byte).
#[cfg(not(target_os = "macos"))]
pub const MAX_SOCKET_PATH_BYTES: usize = 108;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
static SOCKET_SEQ: AtomicU64 = AtomicU64::new(0);

/// What `<id>.json` records about one bridge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocketInfo {
    /// The project root of the Ruvi instance behind the socket.
    pub root: PathBuf,
}

/// The sockets directory, created with mode 0700 if needed.
pub fn sockets_dir(data_dir: &Path) -> io::Result<PathBuf> {
    let dir = data_dir.join(SOCKETS_DIR);
    match fs::symlink_metadata(&dir) {
        Ok(meta) => ensure_real_dir(&dir, &meta)?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(SOCKETS_DIR_MODE)
                .create(&dir)?;
            let meta = fs::symlink_metadata(&dir)?;
            ensure_real_dir(&dir, &meta)?;
        }
        Err(err) => return Err(err),
    }
    // An older directory may have been created with another mode.
    fs::set_permissions(&dir, fs::Permissions::from_mode(SOCKETS_DIR_MODE))?;
    Ok(dir)
}

fn ensure_real_dir(path: &Path, meta: &fs::Metadata) -> io::Result<()> {
    let kind = meta.file_type();
    if kind.is_symlink() || !kind.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} must be a real directory", path.display()),
        ));
    }
    Ok(())
}

/// A new, compact, unique socket path in `dir`.
///
/// Uses an 8-character base36 identifier derived from OS randomness, time, and
/// a monotonic counter rather than a 19-digit nanosecond timestamp (process ids
/// repeat inside the sandbox's own PID namespace, and Unix socket paths have a
/// tight OS byte limit).
#[must_use]
pub fn new_socket_path(dir: &Path) -> PathBuf {
    let id = compact_unique_id();
    dir.join(format!("{id}.{SOCKET_EXT}"))
}

fn compact_unique_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = SOCKET_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(nanos);
    hasher.write_u64(seq);
    hasher.write_u32(std::process::id());
    let mut value = hasher.finish();
    let mut chars = [b'0'; COMPACT_ID_LEN];
    for slot in chars.iter_mut().rev() {
        let digit = usize::try_from(value % 36).unwrap_or(0);
        *slot = BASE36[digit];
        value /= 36;
    }
    String::from_utf8_lossy(&chars).into_owned()
}

/// Returns `true` when binding `socket` failed because the path exceeds the OS
/// Unix domain socket length limit (`SUN_LEN`).
#[must_use]
pub fn is_path_too_long(socket: &Path, err: &io::Error) -> bool {
    let path_len = socket.as_os_str().as_encoded_bytes().len();
    if path_len >= MAX_SOCKET_PATH_BYTES {
        return true;
    }
    let text = err.to_string();
    (err.kind() == io::ErrorKind::InvalidInput && text.contains("SUN_LEN"))
        || text.to_ascii_lowercase().contains("too long")
}

/// Formats a Unix socket bind error with plain-language `$XDG_DATA_HOME`
/// recovery guidance when the OS path-length limit is exceeded.
#[must_use]
pub fn format_bind_error(socket: &Path, err: &io::Error) -> String {
    if is_path_too_long(socket, err) {
        let len = socket.as_os_str().as_encoded_bytes().len();
        let max_usable = MAX_SOCKET_PATH_BYTES - 1;
        return format!(
            "socket path is too long ({len} bytes; OS limit is {max_usable} bytes, \
             108 on Linux / 104 on macOS including NUL). \
             Set a shorter $XDG_DATA_HOME (for example, $HOME/.local/share) \
             and retry with `r` or `:Mcp start`."
        );
    }
    format!("cannot listen: {err}")
}

/// The info file that goes with `socket`.
#[must_use]
pub fn info_path(socket: &Path) -> PathBuf {
    socket.with_extension(INFO_EXT)
}

/// Writes the info file of `socket` atomically with mode `0600`.
pub fn write_info(socket: &Path, info: &SocketInfo) -> io::Result<()> {
    write_private_atomic(&info_path(socket), &serde_json::to_vec(info)?)
}

/// Atomically writes `bytes` to `path` via a same-directory exclusive temporary
/// file created with mode `0600`, synced before rename.
pub(crate) fn write_private_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no parent directory", path.display()),
        )
    })?;
    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("tmp");
    for _ in 0..MAX_TEMP_ATTEMPTS {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(PRIVATE_FILE_MODE)
            .open(&tmp)
        {
            Ok(mut file) => {
                let write_res = file
                    .write_all(bytes)
                    .and_then(|()| file.sync_all())
                    .and_then(|()| {
                        file.set_permissions(fs::Permissions::from_mode(PRIVATE_FILE_MODE))
                    });
                drop(file);
                if let Err(err) = write_res.and_then(|()| fs::rename(&tmp, path)) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "cannot allocate temporary file",
    ))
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
/// bridge that crashed). Non-socket entries are left untouched.
pub fn remove_stale(dir: &Path) {
    for socket in sockets_in(dir) {
        if !is_socket_file(&socket) {
            continue;
        }
        if UnixStream::connect(&socket).is_err() {
            remove(&socket);
        }
    }
}

fn is_socket_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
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
