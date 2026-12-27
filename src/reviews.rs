//! Matches `review/resolved` notifications to the `propose_edit` calls that
//! wait for them. Ruvi may send the notification before the waiting call has
//! registered (it learns the review id from the `review/propose` answer), so
//! an early result is kept until it is asked for.

use std::collections::HashMap;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ruvi_plugin_sdk::protocol::{ReviewId, ReviewResolvedParams};

/// Single-slot capacity for a review resolution notification.
const REVIEW_CHANNEL_CAPACITY: usize = 1;

type ChangeHook = Arc<dyn Fn() + Send + Sync>;

enum Slot {
    Waiting(SyncSender<ReviewResolvedParams>),
    Done(ReviewResolvedParams),
}

#[derive(Default)]
struct Inner {
    slots: HashMap<ReviewId, Slot>,
    on_change: Option<ChangeHook>,
}

/// Open reviews proposed by this plugin.
#[derive(Clone, Default)]
pub struct Reviews {
    inner: Arc<Mutex<Inner>>,
}

impl Reviews {
    /// Registers a callback invoked whenever the pending review count changes.
    pub fn set_on_change(&self, hook: ChangeHook) {
        self.lock().on_change = Some(hook);
    }

    /// Records the user's decision on a review.
    pub fn resolve(&self, resolved: ReviewResolvedParams) {
        let hook = {
            let mut inner = self.lock();
            match inner.slots.remove(&resolved.review) {
                Some(Slot::Waiting(tx)) => {
                    // The caller may have gone (its MCP client disconnected).
                    let _ = tx.send(resolved);
                    inner.on_change.clone()
                }
                Some(Slot::Done(_)) | None => {
                    inner.slots.insert(resolved.review, Slot::Done(resolved));
                    None
                }
            }
        };
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Waits for the user's decision on `review`. `None` when the plugin
    /// stops first.
    #[must_use]
    pub fn wait(&self, review: ReviewId) -> Option<ReviewResolvedParams> {
        let (rx, hook) = {
            let mut inner = self.lock();
            if let Some(Slot::Done(resolved)) = inner.slots.remove(&review) {
                return Some(resolved);
            }
            let (tx, rx) = mpsc::sync_channel(REVIEW_CHANNEL_CAPACITY);
            let prev = inner.slots.insert(review, Slot::Waiting(tx));
            let hook = if matches!(prev, Some(Slot::Waiting(_))) {
                None
            } else {
                inner.on_change.clone()
            };
            (rx, hook)
        };
        if let Some(hook) = hook {
            hook();
        }
        rx.recv().ok()
    }

    /// Returns the number of edit reviews currently waiting for a user decision.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.lock()
            .slots
            .values()
            .filter(|slot| matches!(slot, Slot::Waiting(_)))
            .count()
    }

    /// Wakes all blocked review waiters with `None` when the plugin stops.
    pub fn cancel_all(&self) {
        let hook = {
            let mut inner = self.lock();
            let had_waiting = inner
                .slots
                .values()
                .any(|slot| matches!(slot, Slot::Waiting(_)));
            inner.slots.clear();
            had_waiting.then(|| inner.on_change.clone()).flatten()
        };
        if let Some(hook) = hook {
            hook();
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
#[path = "reviews_tests.rs"]
mod tests;
