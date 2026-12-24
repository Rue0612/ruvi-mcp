//! Tracks active MCP agent socket connections so the status panel can list
//! connected clients and `:Mcp disconnect` / `d` can close them immediately.

use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, PoisonError};

/// Label shown for a socket peer before its MCP `initialize` handshake completes.
pub const CONNECTING_LABEL: &str = "(connecting)";

type ChangeHook = Arc<dyn Fn() + Send + Sync>;

struct Entry {
    id: u64,
    stream: UnixStream,
    label: Option<String>,
}

struct Inner {
    next_id: u64,
    entries: Vec<Entry>,
    on_change: Option<ChangeHook>,
}

/// Thread-safe registry of active MCP agent connections.
#[derive(Clone)]
pub struct Connections {
    inner: Arc<Mutex<Inner>>,
}

impl Default for Connections {
    fn default() -> Self {
        Self::new()
    }
}

impl Connections {
    /// Creates an empty connection registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                next_id: 1,
                entries: Vec::new(),
                on_change: None,
            })),
        }
    }

    /// Registers a callback invoked whenever the active client list changes.
    pub fn set_on_change(&self, hook: ChangeHook) {
        self.lock().on_change = Some(hook);
    }

    /// Attempts to register a new connection if fewer than `limit` are active.
    /// Returns the assigned connection id, or `None` when at capacity.
    #[must_use]
    pub fn try_register(&self, stream: UnixStream, limit: usize) -> Option<u64> {
        let (id, hook) = {
            let mut inner = self.lock();
            if inner.entries.len() >= limit {
                return None;
            }
            let id = inner.next_id;
            inner.next_id += 1;
            inner.entries.push(Entry {
                id,
                stream,
                label: None,
            });
            (id, inner.on_change.clone())
        };
        if let Some(hook) = hook {
            hook();
        }
        Some(id)
    }

    /// Records the sanitized display name for an approved connection.
    pub fn set_client_label(&self, id: u64, label: String) {
        let hook = {
            let mut inner = self.lock();
            let Some(entry) = inner.entries.iter_mut().find(|e| e.id == id) else {
                return;
            };
            entry.label = Some(label);
            inner.on_change.clone()
        };
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Removes a finished connection. No-op if it was already disconnected.
    pub fn remove(&self, id: u64) {
        let hook = {
            let mut inner = self.lock();
            let before = inner.entries.len();
            inner.entries.retain(|e| e.id != id);
            if inner.entries.len() == before {
                return;
            }
            inner.on_change.clone()
        };
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Closes every active client socket stream and resets the active count to
    /// zero. Returns the number of connections closed.
    pub fn disconnect_all(&self) -> usize {
        let (removed, hook) = {
            let mut inner = self.lock();
            let removed = std::mem::take(&mut inner.entries);
            (removed, inner.on_change.clone())
        };
        let count = removed.len();
        for entry in removed {
            let _ = entry.stream.shutdown(Shutdown::Both);
        }
        if count > 0
            && let Some(hook) = hook
        {
            hook();
        }
        count
    }

    /// Snapshot of active client display names in connection order.
    #[must_use]
    pub fn snapshot(&self) -> Vec<String> {
        self.lock()
            .entries
            .iter()
            .map(|entry| {
                entry
                    .label
                    .clone()
                    .unwrap_or_else(|| CONNECTING_LABEL.to_owned())
            })
            .collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
#[path = "connections_tests.rs"]
mod tests;
