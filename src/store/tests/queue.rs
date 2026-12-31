use std::assert_matches;
use std::sync::atomic::Ordering;

use super::{handler, message, setup, signed};
use crate::store::queue::Settlement;
use crate::store::{Claim, Error, Failure, Store};
use http::StatusCode;
use sqlitedb::Priority;
use std::sync::Arc;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(5);
const LEASE: Duration = Duration::from_secs(15);
const START: i64 = 1_800_000_000_000;

fn at(store: &Store, delta: i64) {
    store.clock.millis.store(START + delta, Ordering::Relaxed);
}

async fn submit(store: &Arc<Store>, id: &str) {
    let event = message(id, "/스자 현황");
    assert_eq!(
        handler(store).handle(signed(&event, id)).await,
        StatusCode::OK
    );
}

async fn settle(store: &Store, claim: Claim, action: Settlement) -> Result<(), Error> {
    store
        .write(Priority::High, move |tx, clock| {
            claim.settle(tx, clock, action)
        })
        .await
}

#[tokio::test]
async fn expired_owner_rolls_back_effects_and_keeps_the_head() {
    let (_temp, store) = setup().await;
    at(&store, 0);
    submit(&store, "first").await;
    submit(&store, "second").await;
    let first = store.claim_inbox(LEASE).await.unwrap().unwrap();
    let now = store.clock.millis.clone();
    let result = store
        .write(Priority::High, move |tx, clock| {
            tx.execute(
                "INSERT INTO iris_nonce(scope,nonce_key,expires_at,created_at) VALUES('twentyq','late',1,1)",
                [],
            )?;
            now.store(START + 15_000, Ordering::Relaxed);
            first.settle(tx, clock, Settlement::Complete)
        })
        .await;
    assert_matches!(result, Err(Error::Fenced));
    store
        .db
        .read(|db| -> Result<(), Error> {
            let effects: i64 = db.query_one(
                "SELECT count(*) FROM iris_nonce WHERE nonce_key='late'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(effects, 0);
            Ok(())
        })
        .await
        .unwrap();
    let reclaimed = store.claim_inbox(LEASE).await.unwrap().unwrap();
    assert_eq!(claim_ids(std::slice::from_ref(&reclaimed)), ["first"]);
    assert_eq!(reclaimed.attempts(), 2);
    store
        .fail(reclaimed, Failure::Exhausted, TIMEOUT)
        .await
        .unwrap();
    let next = store.claim_inbox(LEASE).await.unwrap().unwrap();
    assert_eq!(claim_ids(&[next]), ["second"]);
}

#[tokio::test]
async fn a_reclaimed_head_fences_every_action_of_the_previous_owner() {
    let (_temp, store) = setup().await;
    at(&store, 0);
    submit(&store, "first").await;
    let old = store.claim_inbox(LEASE).await.unwrap().unwrap();
    at(&store, 15_000);
    let current = store.claim_inbox(LEASE).await.unwrap().unwrap();
    assert_matches!(
        store.renew_until(&old, LEASE, None).await,
        Err(Error::Fenced)
    );
    assert_matches!(store.begin_model(&old).await, Err(Error::Fenced));
    assert_matches!(
        settle(&store, old, Settlement::Complete).await,
        Err(Error::Fenced)
    );
    settle(&store, current, Settlement::Complete).await.unwrap();
    assert!(store.claim_inbox(LEASE).await.unwrap().is_none());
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
        .fail(first, Failure::RetryAfter(Duration::from_secs(5)), TIMEOUT)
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
        .fail(retried, Failure::CallbackTimeout, TIMEOUT)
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
async fn depth_counts_ready_heads_instead_of_blocked_followups() {
    let (_dir, store) = setup().await;
    at(&store, 0);
    submit(&store, "first").await;
    submit(&store, "second").await;
    let head = store.claim_inbox(LEASE).await.unwrap().unwrap();
    store.sample(Duration::from_secs(3)).await;
    assert_eq!(store.activity.inbox.depth(), Some(0));
    settle(&store, head, Settlement::Complete).await.unwrap();
    store.sample(Duration::from_secs(3)).await;
    assert_eq!(store.activity.inbox.depth(), Some(1));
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

#[tokio::test]
async fn failed_sample_keeps_its_timestamp_but_hides_stale_counts() {
    let (_dir, store) = setup().await;
    submit(&store, "first").await;
    store.sample(Duration::from_secs(3)).await;
    let mut text = String::new();
    store.activity.render(&mut text).unwrap();
    let previous = text
        .lines()
        .find(|line| {
            line.starts_with(
                "twentyq_backlog_snapshot_last_success_timestamp_seconds{queue=\"webhook_inbox\"}",
            )
        })
        .unwrap();
    assert!(text.contains("twentyq_webhook_inbox_rows{status=\"pending\"} 1"));
    store.close().await.unwrap();
    store.sample(Duration::from_secs(3)).await;
    let mut failed = String::new();
    store.activity.render(&mut failed).unwrap();
    assert!(failed.contains(previous));
    assert!(failed.contains("twentyq_backlog_snapshot_success{queue=\"webhook_inbox\"} 0"));
    assert!(!failed.contains("twentyq_webhook_inbox_rows"));
    assert_eq!(store.activity.inbox.depth(), None);
}

#[tokio::test]
async fn failure_checks_the_durable_model_marker_before_releasing_the_claim() {
    for failure in [
        Failure::RetryAfter(Duration::from_secs(1)),
        Failure::Exhausted,
    ] {
        let (_dir, store) = setup().await;
        at(&store, 0);
        submit(&store, "guard").await;
        let claim = store.claim_inbox(LEASE).await.unwrap().unwrap();
        assert!(!claim.model_started());
        store.begin_model(&claim).await.unwrap();
        store.fail(claim, failure, TIMEOUT).await.unwrap();
        at(&store, 60_000);
        assert!(store.claim_inbox(LEASE).await.unwrap().is_none());
        store.db.read(|db|->Result<(),Error>{
            let valid:bool=db.query_one("SELECT
             EXISTS(SELECT 1 FROM iris_webhook_inbox WHERE model_started=1 AND status='manual_review'
                    AND terminal_reason='callback_timeout_uncertain')
             AND NOT EXISTS(SELECT 1 FROM scope_leases)",[],|r|r.get(0))?;
            assert!(valid);
            Ok(())
        }).await.unwrap();
    }
}
