//! Which MCP clients may connect. The first connection of a client asks the
//! user (allow once, always allow, deny); "always" is remembered by the name
//! the client gives in its MCP `initialize`, in `<dataDir>/approved-clients.json`.
//!
//! The socket directory is owner-only, so every client already runs as the
//! user; the question makes sure no agent connects without the user knowing.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::protocol::{ConfirmChoice, ConfirmParams};

/// File, inside the plugin's data directory, listing always-allowed clients.
pub const APPROVALS_FILE: &str = "approved-clients.json";

/// Choice ids of the approval question.
pub const ALLOW_ONCE: &str = "once";
pub const ALLOW_ALWAYS: &str = "always";
pub const DENY: &str = "no";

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

/// The always-allowed clients, kept in a file.
#[derive(Clone, Debug)]
pub struct Approvals {
    file: PathBuf,
}

impl Approvals {
    #[must_use]
    pub fn new(data_dir: &Path) -> Self {
        Self {
            file: data_dir.join(APPROVALS_FILE),
        }
    }

    /// Whether `client` is always allowed. An unreadable file allows nobody.
    #[must_use]
    pub fn is_always_allowed(&self, client: &str) -> bool {
        self.load().clients.iter().any(|name| name == client)
    }

    /// Remembers that `client` is always allowed.
    pub fn allow_always(&self, client: &str) -> io::Result<()> {
        let mut stored = self.load();
        if !stored.clients.iter().any(|name| name == client) {
            stored.clients.push(client.to_owned());
            stored.clients.sort();
        }
        fs::write(&self.file, serde_json::to_vec_pretty(&stored)?)
    }

    fn load(&self) -> Stored {
        fs::read(&self.file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
}

/// The question shown in Ruvi for a new client.
#[must_use]
pub fn question(client: &str, version: &str) -> ConfirmParams {
    let choice = |id: &str, label: &str, shortcut| ConfirmChoice {
        id: id.to_owned(),
        label: label.to_owned(),
        shortcut,
    };
    ConfirmParams {
        title: "New MCP client".to_owned(),
        message: format!(
            "{client} {version} wants to connect to Ruvi. It could read your open buffers, \
             selection and diagnostics, open files, and propose edits for you to review."
        ),
        choices: vec![
            choice(ALLOW_ONCE, "Allow this time", 'o'),
            choice(ALLOW_ALWAYS, &format!("Always allow {client}"), 'a'),
            choice(DENY, "Deny", 'd'),
        ],
        cancel_id: DENY.to_owned(),
    }
}

#[cfg(test)]
#[path = "approvals_tests.rs"]
mod tests;
