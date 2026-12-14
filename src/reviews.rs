//! Matches `review/resolved` notifications to the `propose_edit` calls that
//! wait for them. Ruvi may send the notification before the waiting call has
//! registered (it learns the review id from the `review/propose` answer), so
//! an early result is kept until it is asked for.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;

use crate::protocol::ReviewResolved;

enum Slot {
    Waiting(oneshot::Sender<ReviewResolved>),
    Done(ReviewResolved),
}

/// Open reviews proposed by this plugin.
#[derive(Clone, Default)]
pub struct Reviews {
    slots: Arc<Mutex<HashMap<u64, Slot>>>,
}

impl Reviews {
    /// Records the user's decision on a review.
    pub fn resolve(&self, resolved: ReviewResolved) {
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
    pub async fn wait(&self, review: u64) -> Option<ReviewResolved> {
        let rx = {
            let mut slots = self.lock();
            if let Some(Slot::Done(resolved)) = slots.remove(&review) {
                return Some(resolved);
            }
            let (tx, rx) = oneshot::channel();
            slots.insert(review, Slot::Waiting(tx));
            rx
        };
        rx.await.ok()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<u64, Slot>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
#[path = "reviews_tests.rs"]
mod tests;
