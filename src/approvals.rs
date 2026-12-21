//! Which MCP clients may connect. The first connection of a client asks the
//! user (allow once, always allow, deny); "always" is remembered by the name
//! the client gives in its MCP `initialize`, in `<dataDir>/approved-clients.json`.
//!
//! The socket directory is owner-only, so every client already runs as the
//! user; the question makes sure no agent connects without the user knowing.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::protocol::{ConfirmChoice, ConfirmParams};
use crate::sockets;

/// File, inside the plugin's data directory, listing always-allowed clients.
pub const APPROVALS_FILE: &str = "approved-clients.json";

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

#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    clients: Vec<String>,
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
    clients: Vec<String>,
}

/// The always-allowed clients, kept in a file and cached by file metadata.
#[derive(Clone, Debug)]
pub struct Approvals {
    file: PathBuf,
    cache: Arc<Mutex<Option<CacheEntry>>>,
}

impl Approvals {
    #[must_use]
    pub fn new(data_dir: &Path) -> Self {
        Self {
            file: data_dir.join(APPROVALS_FILE),
            cache: Arc::new(Mutex::new(None)),
        }
    }

    /// Whether `client` is always allowed. An unreadable file allows nobody.
    #[must_use]
    pub fn is_always_allowed(&self, client: &str) -> bool {
        let mut cache = self.lock_cache();
        let Ok(stamp) = file_stamp(&self.file) else {
            *cache = None;
            return false;
        };
        if let Some(entry) = cache.as_ref()
            && entry.stamp == stamp
        {
            return entry.clients.iter().any(|name| name == client);
        }
        let clients = read_stored(&self.file).clients;
        let allowed = clients.iter().any(|name| name == client);
        *cache = Some(CacheEntry { stamp, clients });
        allowed
    }

    /// Remembers that `client` is always allowed, writing atomically with mode
    /// `0600` and updating the in-memory cache.
    pub fn allow_always(&self, client: &str) -> io::Result<()> {
        let mut cache = self.lock_cache();
        let mut clients = self.load_locked(&mut cache);
        if !clients.iter().any(|name| name == client) {
            clients.push(client.to_owned());
            clients.sort();
        }
        let stored = Stored {
            clients: clients.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&stored)?;
        sockets::write_private_atomic(&self.file, &bytes)?;
        *cache = file_stamp(&self.file)
            .ok()
            .map(|stamp| CacheEntry { stamp, clients });
        Ok(())
    }

    fn load_locked(&self, cache: &mut Option<CacheEntry>) -> Vec<String> {
        let Ok(stamp) = file_stamp(&self.file) else {
            *cache = None;
            return Vec::new();
        };
        if let Some(entry) = cache.as_ref()
            && entry.stamp == stamp
        {
            return entry.clients.clone();
        }
        let clients = read_stored(&self.file).clients;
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

fn read_stored(path: &Path) -> Stored {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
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

/// The question shown in Ruvi for a new client.
#[must_use]
pub fn question(client: &str, version: &str) -> ConfirmParams {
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
    ConfirmParams {
        title: "New MCP client".to_owned(),
        message: format!(
            "{label} wants to connect to Ruvi. It could read your open buffers, \
             selection and diagnostics, open files, and propose edits for you to review."
        ),
        choices: vec![
            choice(ALLOW_ONCE, "Allow this time", 'o'),
            choice(ALLOW_ALWAYS, &format!("Always allow {safe_client}"), 'a'),
            choice(DENY, "Deny", 'd'),
        ],
        cancel_id: DENY.to_owned(),
    }
}

#[cfg(test)]
#[path = "approvals_tests.rs"]
mod tests;
