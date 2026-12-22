//! Unix socket peer credential checks (`SO_PEERCRED`) and Linux peer executable
//! identity resolution (`/proc/<pid>/exe` + SHA-256).
//!
//! On Linux, every accepted socket peer must match the bridge owner's UID via
//! `SO_PEERCRED`, and `"Always allow"` binds `(client_name, peer_exe_path,
//! peer_exe_sha256)` using `/proc/<pid>/exe`. When the peer executable cannot
//! be verified (e.g., `(deleted)`, cross-PID-namespace sandbox, or non-Linux
//! Unix such as macOS), [`resolve_identity`] returns `None` and the bridge
//! fails safe to `"Allow once"`.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::SystemTime;

use crate::sha256;

/// Maximum peer executable size hashed for `"Always allow"` verification (256 MiB).
pub const MAX_EXE_HASH_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum verified executable digests retained in the in-memory peer cache.
const MAX_EXE_CACHE_ENTRIES: usize = 32;
/// Suffix Linux appends to `/proc/<pid>/exe` when the running binary was unlinked.
const DELETED_EXE_SUFFIX: &str = " (deleted)";

#[derive(Clone, Debug, PartialEq, Eq)]
struct ExeStamp {
    exe_path: String,
    dev: u64,
    ino: u64,
    len: u64,
    modified: Option<SystemTime>,
    ctime_sec: i64,
    ctime_nsec: i64,
}

fn exe_hash_cache() -> &'static Mutex<Vec<(ExeStamp, String)>> {
    static CACHE: OnceLock<Mutex<Vec<(ExeStamp, String)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Kernel-reported credentials of a connected Unix domain socket peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerCredentials {
    /// Peer UID (`Some` on Linux via `SO_PEERCRED`).
    pub uid: Option<u32>,
    /// Peer PID (`Some` on Linux when the peer is visible in this PID namespace).
    pub pid: Option<u32>,
}

/// Verified executable identity of a connected peer process.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PeerIdentity {
    /// Canonical path reported by `/proc/<pid>/exe`.
    pub exe_path: String,
    /// Lowercase hex SHA-256 digest of the executable inode.
    pub exe_sha256: String,
}

/// Verifies that the peer on `stream` belongs to `expected_uid` and returns its
/// kernel credentials.
pub fn verify_peer(stream: &UnixStream, expected_uid: u32) -> io::Result<PeerCredentials> {
    #[cfg(target_os = "linux")]
    {
        let ucred = rustix::net::sockopt::socket_peercred(stream).map_err(io::Error::from)?;
        let peer_uid = ucred.uid.as_raw();
        if peer_uid != expected_uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("rejected connection from uid {peer_uid} (expected {expected_uid})"),
            ));
        }
        let pid = u32::try_from(ucred.pid.as_raw_nonzero().get()).ok();
        Ok(PeerCredentials {
            uid: Some(peer_uid),
            pid,
        })
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let _ = (stream, expected_uid);
        // On non-Linux Unix (macOS), owner-only 0700 sockets dir + 0600 socket
        // permissions enforce same-user access; stable Rust/rustix do not expose
        // `getpeereid` without `unsafe`.
        Ok(PeerCredentials {
            uid: None,
            pid: None,
        })
    }
}

/// Resolves the peer's verified executable path and SHA-256 digest when the
/// platform supports `/proc/<pid>/exe`. Returns `None` if verification is
/// unsupported or fails, causing the caller to fall back to `"Allow once"`.
#[must_use]
pub fn resolve_identity(creds: PeerCredentials) -> Option<PeerIdentity> {
    #[cfg(target_os = "linux")]
    {
        let pid = creds.pid?;
        let proc_exe = std::path::PathBuf::from(format!("/proc/{pid}/exe"));
        resolve_exe_from_link(&proc_exe, MAX_EXE_HASH_BYTES)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = creds;
        None
    }
}

/// Resolves and hashes an executable symlink such as `/proc/<pid>/exe`.
///
/// Rejects relative targets, NUL bytes, non-UTF-8 paths, `(deleted)` targets,
/// non-regular files, path/inode mismatches, and binaries larger than
/// `max_bytes`. Reuses a bounded in-memory digest cache keyed by path, inode,
/// size, mtime, and ctime.
#[must_use]
pub(crate) fn resolve_exe_from_link(proc_exe_link: &Path, max_bytes: u64) -> Option<PeerIdentity> {
    let target = fs::read_link(proc_exe_link).ok()?;
    if !target.is_absolute() || target.as_os_str().as_encoded_bytes().contains(&0) {
        return None;
    }
    let exe_path = target.to_str()?.to_owned();
    if exe_path.is_empty() || exe_path.ends_with(DELETED_EXE_SUFFIX) {
        return None;
    }
    let mut file = File::open(proc_exe_link).ok()?;
    let open_meta = file.metadata().ok()?;
    if !open_meta.file_type().is_file() || open_meta.len() > max_bytes {
        return None;
    }
    // Verify the path still refers to the same inode we opened, rejecting races
    // where a different binary was swapped into `exe_path`.
    let path_meta = fs::metadata(&target).ok()?;
    if !path_meta.file_type().is_file()
        || open_meta.dev() != path_meta.dev()
        || open_meta.ino() != path_meta.ino()
    {
        return None;
    }
    let stamp = ExeStamp {
        exe_path: exe_path.clone(),
        dev: open_meta.dev(),
        ino: open_meta.ino(),
        len: open_meta.len(),
        modified: open_meta.modified().ok(),
        ctime_sec: open_meta.ctime(),
        ctime_nsec: open_meta.ctime_nsec(),
    };
    if let Some((_, digest)) = exe_hash_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(cached, _)| cached == &stamp)
    {
        return Some(PeerIdentity {
            exe_path,
            exe_sha256: digest.clone(),
        });
    }
    let exe_sha256 = sha256::hash_reader_bounded(&mut file, max_bytes).ok()?;
    let mut cache = exe_hash_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= MAX_EXE_CACHE_ENTRIES {
        cache.remove(0);
    }
    cache.push((stamp, exe_sha256.clone()));
    drop(cache);
    Some(PeerIdentity {
        exe_path,
        exe_sha256,
    })
}

#[cfg(test)]
#[path = "peer_tests.rs"]
mod tests;
