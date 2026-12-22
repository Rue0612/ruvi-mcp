//! Which MCP clients may connect. The first connection of a client asks the
//! user (allow once, always allow, deny); "always" is remembered in
//! `<dataDir>/approved-clients.json` (schema v2), binding the client's declared
//! name to its verified peer executable path and SHA-256 digest.
//!
//! Legacy v1 name-only files are invalidated on load so clients must re-approve
//! once with v2 binary binding. When the peer binary cannot be verified (for
//! example, a deleted binary, a separate PID namespace, or non-Linux Unix),
//! `"Always allow"` is disabled and the bridge falls back safely to
//! `"Allow once"`.

use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::peer::PeerIdentity;
use crate::protocol::{ConfirmChoice, ConfirmParams};
use crate::sha256;
use crate::sockets;

/// File, inside the plugin's data directory, listing always-allowed clients.
pub const APPROVALS_FILE: &str = "approved-clients.json";
/// Current on-disk schema version of [`APPROVALS_FILE`].
pub const APPROVALS_SCHEMA_VERSION: u32 = 2;
/// Maximum bytes read from [`APPROVALS_FILE`] when loading approvals.
const MAX_APPROVALS_FILE_BYTES: u64 = 1024 * 1024;

/// Choice ids of the approval question.
pub const ALLOW_ONCE: &str = "once";
pub const ALLOW_ALWAYS: &str = "always";
pub const DENY: &str = "no";

/// Maximum characters shown per client field (`name` or `version`) in `ui/confirm`.
pub const MAX_CLIENT_FIELD_CHARS: usize = 64;
/// Fallback label when a client sends an empty or control-only name.
const FALLBACK_CLIENT_NAME: &str = "unknown-client";

/// The user's answer for one connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Once,
    Always,
    Deny,
}

impl Answer {
    /// Reads a `ui/confirm` choice; a cancelled or unknown answer denies.
    #[must_use]
    pub fn from_choice(choice: Option<&str>) -> Self {
        match choice {
            Some(ALLOW_ONCE) => Self::Once,
            Some(ALLOW_ALWAYS) => Self::Always,
            _ => Self::Deny,
        }
    }
}

/// One schema-v2 entry binding a client name to its verified peer binary.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ApprovedClient {
    /// Client name reported in MCP `initialize.clientInfo.name`.
    pub client_name: String,
    /// Canonical path of the connecting peer executable.
    pub peer_exe_path: String,
    /// Lowercase hex SHA-256 digest of the connecting peer executable.
    pub peer_exe_sha256: String,
}

impl ApprovedClient {
    fn from_peer(client_name: &str, identity: &PeerIdentity) -> Self {
        Self {
            client_name: client_name.to_owned(),
            peer_exe_path: identity.exe_path.clone(),
            peer_exe_sha256: identity.exe_sha256.clone(),
        }
    }

    fn matches(&self, client_name: &str, identity: &PeerIdentity) -> bool {
        self.client_name == client_name
            && self.peer_exe_path == identity.exe_path
            && self.peer_exe_sha256 == identity.exe_sha256
    }

    fn is_valid(&self) -> bool {
        !self.client_name.is_empty()
            && Path::new(&self.peer_exe_path).is_absolute()
            && sha256::is_valid_hex_digest(&self.peer_exe_sha256)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredV2 {
    version: u32,
    #[serde(default)]
    clients: Vec<ApprovedClient>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
    ino: u64,
}

#[derive(Clone, Debug)]
struct CacheEntry {
    stamp: FileStamp,
    clients: Vec<ApprovedClient>,
}

/// The always-allowed clients, kept in a v2 file and cached by file metadata.
#[derive(Clone, Debug)]
pub struct Approvals {
    file: PathBuf,
    cache: Arc<Mutex<Option<CacheEntry>>>,
}

impl Approvals {
    /// Creates an approvals store backed by `<data_dir>/approved-clients.json`.
    #[must_use]
    pub fn new(data_dir: &Path) -> Self {
        Self {
            file: data_dir.join(APPROVALS_FILE),
            cache: Arc::new(Mutex::new(None)),
        }
    }

    /// Whether `(client_name, identity)` is always allowed in schema v2.
    /// Legacy v1, corrupt, or unreadable files allow nobody.
    #[must_use]
    pub fn is_always_allowed(&self, client_name: &str, identity: &PeerIdentity) -> bool {
        let mut cache = self.lock_cache();
        let Ok(stamp) = file_stamp(&self.file) else {
            *cache = None;
            return false;
        };
        if let Some(entry) = cache.as_ref()
            && entry.stamp == stamp
        {
            return entry
                .clients
                .iter()
                .any(|entry| entry.matches(client_name, identity));
        }
        let clients = read_stored_v2(&self.file);
        let allowed = clients
            .iter()
            .any(|entry| entry.matches(client_name, identity));
        *cache = Some(CacheEntry { stamp, clients });
        allowed
    }

    /// Remembers that `(client_name, identity)` is always allowed, writing
    /// schema v2 atomically with mode `0600` and updating the in-memory cache.
    pub fn allow_always(&self, client_name: &str, identity: &PeerIdentity) -> io::Result<()> {
        let candidate = ApprovedClient::from_peer(client_name, identity);
        if !candidate.is_valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot persist unverified client identity",
            ));
        }
        let mut cache = self.lock_cache();
        let mut clients = self.load_locked(&mut cache);
        if !clients
            .iter()
            .any(|entry| entry.matches(client_name, identity))
        {
            clients.push(candidate);
            clients.sort();
        }
        let stored = StoredV2 {
            version: APPROVALS_SCHEMA_VERSION,
            clients: clients.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&stored)?;
        sockets::write_private_atomic(&self.file, &bytes)?;
        *cache = file_stamp(&self.file)
            .ok()
            .map(|stamp| CacheEntry { stamp, clients });
        Ok(())
    }

    fn load_locked(&self, cache: &mut Option<CacheEntry>) -> Vec<ApprovedClient> {
        let Ok(stamp) = file_stamp(&self.file) else {
            *cache = None;
            return Vec::new();
        };
        if let Some(entry) = cache.as_ref()
            && entry.stamp == stamp
        {
            return entry.clients.clone();
        }
        let clients = read_stored_v2(&self.file);
        *cache = Some(CacheEntry {
            stamp,
            clients: clients.clone(),
        });
        clients
    }

    fn lock_cache(&self) -> MutexGuard<'_, Option<CacheEntry>> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn file_stamp(path: &Path) -> io::Result<FileStamp> {
    let meta = fs::metadata(path)?;
    Ok(FileStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
        ino: meta.ino(),
    })
}

fn read_stored_v2(path: &Path) -> Vec<ApprovedClient> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_APPROVALS_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > MAX_APPROVALS_FILE_BYTES
    {
        return Vec::new();
    }
    let Ok(stored) = serde_json::from_slice::<StoredV2>(&bytes) else {
        // Legacy v1 (`{"clients":["name"]}`) lacks `version` and object entries,
        // so it cleanly invalidates to empty without crashing.
        return Vec::new();
    };
    if stored.version != APPROVALS_SCHEMA_VERSION {
        return Vec::new();
    }
    stored
        .clients
        .into_iter()
        .filter(ApprovedClient::is_valid)
        .collect()
}

/// Strips control, line-separator, and bidirectional override characters and
/// truncates to [`MAX_CLIENT_FIELD_CHARS`] characters before display.
#[must_use]
pub(crate) fn sanitize_display(raw: &str) -> String {
    let out: String = raw
        .chars()
        .filter(|&ch| !is_unsafe_display_char(ch))
        .skip_while(|ch| ch.is_whitespace())
        .take(MAX_CLIENT_FIELD_CHARS)
        .collect();
    out.trim_end().to_owned()
}

fn is_unsafe_display_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}' | '\u{200E}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// The question shown in Ruvi for a new client. When `identity` is `None`,
/// `"Always allow"` is omitted so unverified peers can only be allowed once.
#[must_use]
pub fn question(client: &str, version: &str, identity: Option<&PeerIdentity>) -> ConfirmParams {
    let choice = |id: &str, label: &str, shortcut| ConfirmChoice {
        id: id.to_owned(),
        label: label.to_owned(),
        shortcut,
    };
    let safe_client = sanitize_display(client);
    let safe_client = if safe_client.is_empty() {
        FALLBACK_CLIENT_NAME.to_owned()
    } else {
        safe_client
    };
    let safe_version = sanitize_display(version);
    let label = if safe_version.is_empty() {
        safe_client.clone()
    } else {
        format!("{safe_client} {safe_version}")
    };
    let mut choices = vec![choice(ALLOW_ONCE, "Allow this time", 'o')];
    let message = if identity.is_some() {
        choices.push(choice(
            ALLOW_ALWAYS,
            &format!("Always allow {safe_client}"),
            'a',
        ));
        format!(
            "{label} wants to connect to Ruvi. It could read your open buffers, \
             selection and diagnostics, open files, and propose edits for you to review."
        )
    } else {
        format!(
            "{label} wants to connect to Ruvi. It could read your open buffers, \
             selection and diagnostics, open files, and propose edits for you to review. \
             (Peer binary identity could not be verified, so Always allow is unavailable.)"
        )
    };
    choices.push(choice(DENY, "Deny", 'd'));
    ConfirmParams {
        title: "New MCP client".to_owned(),
        message,
        choices,
        cancel_id: DENY.to_owned(),
    }
}

#[cfg(test)]
#[path = "approvals_tests.rs"]
mod tests;
