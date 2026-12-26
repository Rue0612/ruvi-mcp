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
