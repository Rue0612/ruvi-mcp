//! A decision reaches its waiter whether it arrives before or after the wait.

use std::thread;
use std::time::Duration;

use ruvi_plugin_sdk::protocol::ReviewDecision;

use super::*;

fn resolved(review: u64, decision: ReviewDecision) -> ReviewResolvedParams {
    ReviewResolvedParams {
        review: ReviewId(review),
        decision,
        applied: Vec::new(),
    }
}

#[test]
fn decision_after_the_wait_is_delivered() {
    let reviews = Reviews::default();
    let waiter = thread::spawn({
        let reviews = reviews.clone();
        move || reviews.wait(ReviewId(3))
    });
    thread::sleep(Duration::from_millis(20));
    reviews.resolve(resolved(3, ReviewDecision::Accepted));
    assert_eq!(
        waiter.join().unwrap(),
        Some(resolved(3, ReviewDecision::Accepted))
    );
}

#[test]
fn decision_before_the_wait_is_kept() {
    let reviews = Reviews::default();
    reviews.resolve(resolved(4, ReviewDecision::Rejected));
    assert_eq!(
        reviews.wait(ReviewId(4)),
        Some(resolved(4, ReviewDecision::Rejected))
    );
}

#[test]
fn other_reviews_do_not_wake_a_waiter() {
    let reviews = Reviews::default();
    reviews.resolve(resolved(1, ReviewDecision::Accepted));
    let waiter = thread::spawn({
        let reviews = reviews.clone();
        move || reviews.wait(ReviewId(2))
    });
    thread::sleep(Duration::from_millis(20));
    assert!(!waiter.is_finished());
    reviews.resolve(resolved(2, ReviewDecision::Partial));
    assert_eq!(
        waiter.join().unwrap().unwrap().decision,
        ReviewDecision::Partial
    );
}

#[test]
fn cancel_all_wakes_blocked_waiters_with_none() {
    let reviews = Reviews::default();
    let waiter = thread::spawn({
        let reviews = reviews.clone();
        move || reviews.wait(ReviewId(9))
    });
    thread::sleep(Duration::from_millis(20));
    reviews.cancel_all();
    assert_eq!(waiter.join().unwrap(), None);
}

#[test]
fn on_change_fires_outside_lock_when_pending_count_changes() {
    let reviews = Reviews::default();
    let (tx, rx) = mpsc::channel();
    let observed = reviews.clone();
    reviews.set_on_change(Arc::new(move || {
        let _ = tx.send(observed.pending_count());
    }));

    // Waiting increments pending count and fires the hook without deadlocking.
    let waiter1 = thread::spawn({
        let reviews = reviews.clone();
        move || reviews.wait(ReviewId(10))
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);

    // Resolving a waiting review decrements pending count and fires the hook.
    reviews.resolve(resolved(10, ReviewDecision::Accepted));
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 0);
    assert_eq!(
        waiter1.join().unwrap(),
        Some(resolved(10, ReviewDecision::Accepted))
    );

    // Early resolution + immediate wait + empty cancel_all do not change pending count.
    reviews.resolve(resolved(11, ReviewDecision::Rejected));
    assert_eq!(
        reviews.wait(ReviewId(11)),
        Some(resolved(11, ReviewDecision::Rejected))
    );
    reviews.cancel_all();
    assert!(rx.recv_timeout(Duration::from_millis(30)).is_err());

    // Cancelling a waiting review fires the hook with count 0.
    let waiter2 = thread::spawn({
        let reviews = reviews.clone();
        move || reviews.wait(ReviewId(12))
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
    reviews.cancel_all();
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 0);
    assert_eq!(waiter2.join().unwrap(), None);
}
