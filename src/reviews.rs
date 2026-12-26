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

enum Slot {
    Waiting(SyncSender<ReviewResolvedParams>),
    Done(ReviewResolvedParams),
}

/// Open reviews proposed by this plugin.
#[derive(Clone, Default)]
pub struct Reviews {
    slots: Arc<Mutex<HashMap<ReviewId, Slot>>>,
}

impl Reviews {
    /// Records the user's decision on a review.
    pub fn resolve(&self, resolved: ReviewResolvedParams) {
        let mut slots = self.lock();
        match slots.remove(&resolved.review) {
            Some(Slot::Waiting(tx)) => {
                // The caller may have gone (its MCP client disconnected).
                let _ = tx.send(resolved);
            }
            Some(Slot::Done(_)) | None => {
                slots.insert(resolved.review, Slot::Done(resolved));
            }
        }
    }

    /// Waits for the user's decision on `review`. `None` when the plugin
    /// stops first.
    #[must_use]
    pub fn wait(&self, review: ReviewId) -> Option<ReviewResolvedParams> {
        let rx = {
            let mut slots = self.lock();
            if let Some(Slot::Done(resolved)) = slots.remove(&review) {
                return Some(resolved);
            }
            let (tx, rx) = mpsc::sync_channel(REVIEW_CHANNEL_CAPACITY);
            slots.insert(review, Slot::Waiting(tx));
            rx
        };
        rx.recv().ok()
    }

    /// Returns the number of edit reviews currently waiting for a user decision.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.lock()
            .values()
            .filter(|slot| matches!(slot, Slot::Waiting(_)))
            .count()
    }

    /// Wakes all blocked review waiters with `None` when the plugin stops.
    pub fn cancel_all(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ReviewId, Slot>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
#[path = "reviews_tests.rs"]
mod tests;
