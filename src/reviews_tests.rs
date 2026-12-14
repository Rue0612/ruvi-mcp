//! A decision reaches its waiter whether it arrives before or after the wait.

use super::*;

fn resolved(review: u64, decision: &str) -> ReviewResolved {
    ReviewResolved {
        review,
        decision: decision.to_owned(),
        applied: Vec::new(),
    }
}

#[tokio::test]
async fn decision_after_the_wait_is_delivered() {
    let reviews = Reviews::default();
    let waiter = tokio::spawn({
        let reviews = reviews.clone();
        async move { reviews.wait(3).await }
    });
    tokio::task::yield_now().await;
    reviews.resolve(resolved(3, "accepted"));
    assert_eq!(waiter.await.unwrap(), Some(resolved(3, "accepted")));
}

#[tokio::test]
async fn decision_before_the_wait_is_kept() {
    let reviews = Reviews::default();
    reviews.resolve(resolved(4, "rejected"));
    assert_eq!(reviews.wait(4).await, Some(resolved(4, "rejected")));
}

#[tokio::test]
async fn other_reviews_do_not_wake_a_waiter() {
    let reviews = Reviews::default();
    reviews.resolve(resolved(1, "accepted"));
    let waiter = tokio::spawn({
        let reviews = reviews.clone();
        async move { reviews.wait(2).await }
    });
    tokio::task::yield_now().await;
    assert!(!waiter.is_finished());
    reviews.resolve(resolved(2, "partial"));
    assert_eq!(waiter.await.unwrap().unwrap().decision, "partial");
}
