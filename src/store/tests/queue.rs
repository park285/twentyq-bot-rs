use std::sync::atomic::Ordering;

use super::{handler, message, setup, signed};
use crate::store::queue::{self, Admission, Pending, Settlement, Source};
use crate::store::{Claim, Error, Failure, FailurePolicy, Lifetime, QueueLimits, Store};
use http::StatusCode;
use sqlitedb::Priority;
use std::time::Duration;

const POLICY: FailurePolicy = FailurePolicy {
    timeout: Duration::from_secs(5),
    dead_retention: Duration::from_hours(192),
};
const LEASE: Duration = Duration::from_secs(15);
const START: i64 = 1_800_000_000_000;

fn limits(capacity: u32) -> QueueLimits {
    QueueLimits {
        capacity: capacity.try_into().unwrap(),
        ttl: Duration::from_secs(300),
        lifetime: Lifetime::Row,
    }
}

fn at(store: &Store, delta: i64) {
    store.clock.millis.store(START + delta, Ordering::Relaxed);
}

fn batch(user: &str, message_id: &str) -> Pending {
    Pending {
        user_id: user.into(),
        content: String::new(),
        room_id: "room".into(),
        message_id: message_id.into(),
        thread_id: None,
        sender: None,
        is_chain_batch: true,
        batch_questions: vec!["생물인가요".into(), "정답 고양이".into()],
    }
}

async fn submit(store: &Store, user: &str, id: &str, capacity: u32) -> Admission {
    let item = batch(user, id);
    store
        .write(Priority::Normal, move |tx, clock| {
            queue::enqueue(tx, &item, limits(capacity), clock.now()?)
        })
        .await
        .unwrap()
}

fn pending(claim: &Claim) -> &Pending {
    let Source::Pending { item, .. } = &claim.source else {
        panic!()
    };
    item
}

async fn settle(store: &Store, claim: Claim, action: Settlement) -> Result<(), Error> {
    store
        .write(Priority::High, move |tx, clock| {
            claim.settle(tx, clock, action)
        })
        .await
}

#[tokio::test]
async fn concurrent_last_slot_has_one_winner_and_preserves_queued_uniqueness() {
    let (_temp, store) = setup().await;
    at(&store, 0);
    let (left, right) = tokio::join!(
        submit(&store, "one", "m1", 1),
        submit(&store, "two", "m2", 1)
    );
    assert!(matches!(
        (left, right),
        (Admission::Queued(_), Admission::Full) | (Admission::Full, Admission::Queued(_))
    ));
    let first = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    let user = &pending(&first).user_id;
    assert!(matches!(
        submit(&store, user, "later", 1).await,
        Admission::Queued(_)
    ));
    assert_eq!(
        submit(&store, user, "duplicate", 1).await,
        Admission::Duplicate
    );
    assert!(store.claim_pending("room", LEASE).await.unwrap().is_none());
    assert_eq!(
        store.due_scopes("", 10).await.unwrap(),
        Vec::<String>::new()
    );
    settle(&store, first, Settlement::Complete).await.unwrap();
    let next = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    assert_eq!(pending(&next).message_id, "later");
}

#[tokio::test]
async fn continuation_holds_fifo_and_resets_only_the_next_question_budget() {
    let (_temp, store) = setup().await;
    at(&store, 0);
    submit(&store, "a", "first", 2).await;
    let old = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    submit(&store, "a", "second", 2).await;
    at(&store, 15_000);
    let reclaimed = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    assert_eq!(reclaimed.attempts(), 2);
    assert!(matches!(store.renew(&old, LEASE).await, Err(Error::Fenced)));
    assert!(matches!(
        settle(&store, old, Settlement::Complete).await,
        Err(Error::Fenced)
    ));
    settle(&store, reclaimed, Settlement::Continue(limits(2).ttl))
        .await
        .unwrap();
    assert_eq!(submit(&store, "b", "third", 2).await, Admission::Full);
    assert_eq!(store.due_scopes("", 1).await.unwrap(), ["room"]);
    let rest = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    assert_eq!(rest.attempts(), 1);
    assert_eq!(pending(&rest).message_id, "first");
    assert_eq!(pending(&rest).batch_questions, ["정답 고양이"]);
    settle(&store, rest, Settlement::Complete).await.unwrap();
    let second = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    assert_eq!(pending(&second).message_id, "second");
}

#[tokio::test]
async fn running_work_survives_ttl_but_an_expired_continuation_does_not() {
    let (_temp, store) = setup().await;
    at(&store, 0);
    submit(&store, "a", "first", 5).await;
    let first = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    store
        .fail(first, Failure::RetryAfter(Duration::from_secs(5)), POLICY)
        .await
        .unwrap();
    assert!(store.claim_pending("room", LEASE).await.unwrap().is_none());
    at(&store, 300_000);
    let second = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    assert_eq!(second.attempts(), 2);
    settle(&store, second, Settlement::Continue(Duration::from_secs(1)))
        .await
        .unwrap();
    assert_eq!(submit(&store, "a", "new", 5).await, Admission::Duplicate);
    at(&store, 301_000);
    assert_eq!(
        store.due_scopes("", 32).await.unwrap(),
        Vec::<String>::new()
    );
    assert!(matches!(
        submit(&store, "a", "new", 5).await,
        Admission::Queued(_)
    ));
    let new = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    assert_eq!(pending(&new).message_id, "new");
}

#[tokio::test]
async fn expired_owner_rolls_back_effects_and_keeps_the_head() {
    let (_temp, store) = setup().await;
    at(&store, 0);
    submit(&store, "a", "first", 2).await;
    let first = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    let now = store.clock.millis.clone();
    let result = store
        .write(Priority::High, move |tx, clock| {
            queue::enqueue(tx, &batch("b", "second"), limits(2), clock.now()?)?;
            now.store(START + 15_000, Ordering::Relaxed);
            first.settle(tx, clock, Settlement::Complete)
        })
        .await;
    assert!(matches!(result, Err(Error::Fenced)));
    let second = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    assert_eq!(pending(&second).message_id, "first");
    store
        .fail(second, Failure::Exhausted, POLICY)
        .await
        .unwrap();
    assert!(store.claim_pending("room", LEASE).await.unwrap().is_none());
}

#[tokio::test]
async fn inbox_serializes_threads_independently_and_redelivery_does_not_jump_the_head() {
    let (_temp, store) = setup().await;
    at(&store, 0);
    let inbox = handler(&store);
    for (id, thread) in [("one", "a"), ("two", "a"), ("three", "b")] {
        let mut event = message(id, "/스자 현황");
        event["threadId"] = thread.into();
        assert_eq!(inbox.handle(signed(&event, id)).await, StatusCode::OK);
    }
    let first = store.claim_inbox(LEASE).await.unwrap().unwrap();
    let separate = store.claim_inbox(LEASE).await.unwrap().unwrap();
    assert_ne!(first.ordering_key(), separate.ordering_key());
    assert!(store.claim_inbox(LEASE).await.unwrap().is_none());
    store
        .fail(first, Failure::RetryAfter(Duration::from_secs(5)), POLICY)
        .await
        .unwrap();
    settle(&store, separate, Settlement::Complete)
        .await
        .unwrap();
    assert!(store.claim_inbox(LEASE).await.unwrap().is_none());
    at(&store, 5_000);
    let retried = store.claim_inbox(LEASE).await.unwrap().unwrap();
    assert_eq!(retried.attempts(), 2);
    store
        .fail(retried, Failure::CallbackTimeout, POLICY)
        .await
        .unwrap();
    let later = store.claim_inbox(LEASE).await.unwrap().unwrap();
    assert_eq!(later.attempts(), 1);
    settle(&store, later, Settlement::Complete).await.unwrap();
    store.db.read(|db| -> Result<(), Error> {
        let matches: i64 = db.query_row("SELECT count(*) FROM iris_webhook_inbox WHERE
        (status = 'completed' AND payload = '{}') OR (status = 'manual_review' AND payload ->> 'messageId' = 'one')", [], |r| r.get(0))?;
        assert_eq!(matches, 3);
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn depth_counts_ready_heads_and_continuations_instead_of_blocked_followups() {
    let (_dir, store) = setup().await;
    at(&store, 0);
    submit(&store, "a", "first", 2).await;
    let job = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    submit(&store, "a", "second", 2).await;
    store.sample(Duration::from_secs(3)).await;
    assert_eq!(store.activity.pending.depth(), Some(0));
    settle(&store, job, Settlement::Continue(limits(2).ttl))
        .await
        .unwrap();
    store.sample(Duration::from_secs(3)).await;
    assert_eq!(store.activity.pending.depth(), Some(1));
}

#[tokio::test]
async fn batch_admits_only_the_oldest_message_of_each_available_thread() {
    let (_dir, store) = setup().await;
    let inbox = handler(&store);
    for (id, thread) in [
        ("one", "201"),
        ("two", "201"),
        ("three", "302"),
        ("four", "403"),
    ] {
        let mut body = message(id, "/스자 현황");
        body["threadId"] = thread.into();
        assert_eq!(inbox.handle(signed(&body, id)).await, StatusCode::OK);
    }
    let stop = tokio_util::sync::CancellationToken::new();
    let cancelled = stop.child_token();
    cancelled.cancel();
    assert!(
        store
            .claim_heads(LEASE, 2, cancelled)
            .await
            .unwrap()
            .is_empty()
    );
    let heads = store.claim_heads(LEASE, 2, stop.clone()).await.unwrap();
    assert_eq!(claim_ids(&heads), ["one", "three"]);
    assert_eq!(
        claim_ids(&store.claim_heads(LEASE, 2, stop.clone()).await.unwrap()),
        ["four"]
    );
    assert!(
        store
            .claim_heads(LEASE, 2, stop.clone())
            .await
            .unwrap()
            .is_empty()
    );
    for head in heads {
        settle(&store, head, Settlement::Complete).await.unwrap();
    }
    assert_eq!(
        claim_ids(&store.claim_heads(LEASE, 2, stop.clone()).await.unwrap()),
        ["two"]
    );
}

fn claim_ids(items: &[Claim]) -> Vec<String> {
    items
        .iter()
        .map(|claim| {
            let crate::store::Incoming::Command(turn) = claim.decode("/스자").unwrap() else {
                panic!()
            };
            turn.message_id
        })
        .collect::<Vec<_>>()
}
