use std::sync::atomic::Ordering;

use super::{handler, message, setup, signed};
use crate::store::queue::{self, Admission, Pending, Settlement, Source};
use crate::store::{Claim, Error, Failure, FailurePolicy, Lifetime, QueueLimits, Store};
use http::StatusCode;
use sqlitedb::Priority;
use sqlitedb::rusqlite::params;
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
        chain_condition: crate::command::Condition::Always,
        chain_step: 0,
    }
}

async fn submit(store: &Store, user: &str, id: &str, capacity: u32) -> Admission {
    let item = batch(user, id);
    store
        .write(Priority::Normal, move |tx, clock| {
            queue::enqueue(tx, &item.try_into()?, limits(capacity), clock.now()?)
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
async fn only_the_completed_origin_in_the_same_scope_dates_a_chain() {
    let (_temp, store) = setup().await;
    at(&store, 0);
    let mut item = batch("u", "chain");
    item.sender = Some("원래 이름".to_owned());
    store
        .write(Priority::Normal, move |tx, clock| {
            queue::enqueue(tx, &item.try_into()?, limits(1), clock.now()?)
        })
        .await
        .unwrap();
    let claim = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    store
        .write(Priority::Normal, move |tx, _| {
            assert_eq!(claim.received_at(tx)?, START);
            tx.execute(
                include_str!("../queries/admit.sql"),
                params![
                    crate::scope::token("chain"),
                    claim.ordering_key(),
                    "{}",
                    START - 1
                ],
            )?;
            assert_eq!(claim.received_at(tx)?, START);
            tx.execute(
                "UPDATE iris_webhook_inbox SET status='completed',terminal_at=?1",
                [START],
            )?;
            assert_eq!(claim.received_at(tx)?, START - 1);
            tx.execute(
                "UPDATE iris_webhook_inbox SET ordering_key=?1",
                [crate::scope::token("other")],
            )?;
            assert_eq!(claim.received_at(tx)?, START);
            tx.execute(
                "UPDATE iris_webhook_inbox SET ordering_key=?1,created_at=?2",
                params![claim.ordering_key(), START + 1],
            )?;
            assert_eq!(claim.received_at(tx)?, START);
            Ok(())
        })
        .await
        .unwrap();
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
    assert!(matches!(
        store.renew_until(&old, LEASE, None).await,
        Err(Error::Fenced)
    ));
    assert!(matches!(
        settle(&store, old, Settlement::Complete).await,
        Err(Error::Fenced)
    ));
    settle(&store, reclaimed, Settlement::Continue)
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
    settle(&store, second, Settlement::Continue).await.unwrap();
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
            queue::enqueue(
                tx,
                &batch("b", "second").try_into()?,
                limits(2),
                clock.now()?,
            )?;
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
    settle(&store, job, Settlement::Continue).await.unwrap();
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

#[tokio::test]
async fn pending_selection_and_metrics_skip_live_inbox_owners_before_paging() {
    let (_dir, store) = setup().await;
    at(&store, 0);
    let event = message("busy", "/스자 현황");
    assert_eq!(
        handler(&store).handle(signed(&event, "busy")).await,
        StatusCode::OK
    );
    let _owner = store.claim_inbox(LEASE).await.unwrap().unwrap();
    submit(&store, "a", "first", 2).await;
    let mut free = batch("b", "second");
    free.room_id = "z-room".into();
    store
        .write(Priority::Normal, move |tx, clock| {
            queue::enqueue(tx, &free.try_into()?, limits(2), clock.now()?)
        })
        .await
        .unwrap();
    assert!(store.claim_pending("room", LEASE).await.unwrap().is_none());
    store.sample(Duration::from_secs(3)).await;
    assert_eq!(store.activity.pending.depth(), Some(1));
    assert_eq!(store.due_scopes("", 1).await.unwrap(), ["z-room"]);
    assert_eq!(store.due_scopes("", 0).await.unwrap(), Vec::<String>::new());
    at(&store, 15_000);
    assert_eq!(store.due_scopes("", 1).await.unwrap(), ["room"]);
    assert_eq!(store.due_scopes("room", 1).await.unwrap(), ["z-room"]);
    store.sample(Duration::from_secs(3)).await;
    assert_eq!(store.activity.pending.depth(), Some(2));
}

#[tokio::test]
async fn failed_sample_keeps_its_timestamp_but_hides_stale_counts() {
    let (_dir, store) = setup().await;
    submit(&store, "a", "first", 2).await;
    store.sample(Duration::from_secs(3)).await;
    let mut text = String::new();
    store.activity.render(&mut text).unwrap();
    let previous = text
        .lines()
        .find(|line| {
            line.starts_with(
                "twentyq_backlog_snapshot_last_success_timestamp_seconds{queue=\"pending_queue\"}",
            )
        })
        .unwrap();
    assert!(text.contains("twentyq_pending_queue_rows{status=\"queued\"} 1"));
    store.close().await.unwrap();
    store.sample(Duration::from_secs(3)).await;
    let mut failed = String::new();
    store.activity.render(&mut failed).unwrap();
    assert!(failed.contains(previous));
    assert!(failed.contains("twentyq_backlog_snapshot_success{queue=\"pending_queue\"} 0"));
    assert!(!failed.contains("twentyq_pending_queue_rows"));
    assert_eq!(store.activity.pending.depth(), None);
}

#[tokio::test]
async fn failure_checks_the_durable_model_marker_before_releasing_either_lane() {
    for failure in [
        Failure::RetryAfter(Duration::from_secs(1)),
        Failure::Exhausted,
    ] {
        let (_dir, store) = setup().await;
        at(&store, 0);
        handler(&store)
            .handle(signed(&message("guard", "/스자 현황"), "guard"))
            .await;
        let claim = store.claim_inbox(LEASE).await.unwrap().unwrap();
        assert!(!claim.model_started());
        store.begin_model(&claim).await.unwrap();
        store.fail(claim, failure, POLICY).await.unwrap();
        submit(&store, "a", "pending", 2).await;
        let claim = store.claim_pending("room", LEASE).await.unwrap().unwrap();
        assert!(!claim.model_started());
        store.begin_model(&claim).await.unwrap();
        store.fail(claim, failure, POLICY).await.unwrap();
        at(&store, 60_000);
        assert!(store.claim_pending("room", LEASE).await.unwrap().is_none());
        assert!(store.claim_inbox(LEASE).await.unwrap().is_none());
        store.db.read(|db|->Result<(),Error>{
            let valid:bool=db.query_one("SELECT
             EXISTS(SELECT 1 FROM iris_webhook_inbox WHERE model_started=1 AND status='manual_review'
                    AND terminal_reason='callback_timeout_uncertain')
             AND EXISTS(SELECT 1 FROM game_pending_messages WHERE model_started=1 AND claim_status='dead'
                    AND terminal_reason='callback_timeout_uncertain')
             AND NOT EXISTS(SELECT 1 FROM scope_leases)",[],|r|r.get(0))?;
            assert!(valid);
            Ok(())
        }).await.unwrap();
    }
}

#[tokio::test]
async fn a_pending_counter_that_cannot_advance_stays_local_to_the_claimed_row() {
    let (_dir, store) = setup().await;
    at(&store, 0);
    submit(&store, "a", "huge", 2).await;
    submit(&store, "b", "next", 2).await;
    let old = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    store.test_execute("UPDATE game_pending_messages SET claim_attempts=9223372036854775807 WHERE claim_status='claimed'").await;
    assert!(matches!(store.check().await, Err(Error::InvalidData)));
    at(&store, 20_000);
    let job = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    assert!(job.exhausted(u32::MAX));
    assert!(matches!(
        store.fail(old, Failure::Exhausted, POLICY).await,
        Err(Error::Fenced)
    ));
    store.fail(job, Failure::Exhausted, POLICY).await.unwrap();
    let next = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    assert_eq!(pending(&next).message_id, "next");
    store.check().await.unwrap();
}

#[tokio::test]
async fn invalid_pending_player_text_is_returned_as_an_isolatable_claim() {
    let (_dir, store) = setup().await;
    at(&store, 0);
    submit(&store, "first", "broken", 2).await;
    submit(&store, "other", "ok", 2).await;
    store
        .test_execute(
            "UPDATE game_pending_messages SET user_id=CAST(x'80' AS TEXT) WHERE user_id='first'",
        )
        .await;
    assert!(matches!(store.check().await, Err(Error::InvalidData)));
    let invalid = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    assert!(invalid.pending_id().is_some());
    assert!(matches!(invalid.decode("/스자"), Err(Error::InvalidData)));
    store
        .fail(invalid, Failure::InconsistentIdentity, POLICY)
        .await
        .unwrap();
    let next = store.claim_pending("room", LEASE).await.unwrap().unwrap();
    assert_eq!(pending(&next).message_id, "ok");
}

#[tokio::test]
async fn bad_scope_text_never_blocks_dispatch_or_the_backlog_sample() {
    let (_temp, store) = setup().await;
    at(&store, 0);
    submit(&store, "u1", "first", 4).await;
    store
        .test_execute(
            "INSERT INTO game_pending_messages(game,chat_id,user_id,payload,enqueued_at,expires_at)
        VALUES('twentyq',CAST(x'0180' AS TEXT),'u','{}',1,1900000000000)",
        )
        .await;
    assert_eq!(store.due_scopes("", 1).await.unwrap(), ["room"]);
    store.sample(Duration::from_secs(3)).await;
    assert_eq!(store.activity.pending.depth(), Some(1));
}

#[tokio::test]
async fn invalid_scopes_are_retired_in_fifo_order_only_after_their_owner_is_gone() {
    let (_temp, store) = setup().await;
    at(&store, 0);
    submit(&store, "u1", "first", 4).await;
    store.test_execute("INSERT INTO game_pending_messages(game,chat_id,user_id,payload,enqueued_at,expires_at,
        claim_status,claim_token,lease_until,claim_attempts,model_started) VALUES
        ('twentyq',CAST(x'0180' AS TEXT),'stale','{}',1,1790000000000,'claimed','older',1799000000000,2,1),
        ('twentyq',CAST(x'0180' AS TEXT),'next','{}',2,1900000000000,'queued',NULL,NULL,0,0),
        ('twentyq',CAST(x'0280' AS TEXT),'owner','{}',3,1900000000000,'claimed','live',1800000015000,1,0),
        ('twentyq',CAST(x'0380' AS TEXT),'leased','{}',4,1900000000000,'claimed','token',1799000000000,1,0);
        INSERT INTO scope_leases VALUES('key','token',1800000015000);").await;
    assert_eq!(
        store.dispatchable_scopes("", 8, POLICY).await.unwrap(),
        ["room"]
    );
    store.db.read(|db|->Result<_,Error>{
        assert!(db.query_one("SELECT
            (SELECT count(*) FROM game_pending_messages WHERE claim_status='dead')=1
            AND EXISTS(SELECT 1 FROM game_pending_messages WHERE user_id='stale'
                AND terminal_reason='callback_timeout_uncertain' AND claim_attempts=2 AND model_started=1
                AND expires_at=?1 AND claim_token IS NULL)
            AND EXISTS(SELECT 1 FROM game_pending_messages WHERE user_id='next' AND claim_status='queued')",
            [START+192*3_600_000],|r|r.get::<_,bool>(0))?);
        Ok(())
    }).await.unwrap();
    at(&store, 15_000);
    assert_eq!(
        store.dispatchable_scopes("", 8, POLICY).await.unwrap(),
        ["room"]
    );
    store
        .db
        .read(|db| -> Result<_, Error> {
            assert_eq!(
                db.query_one(
                    "SELECT count(*) FROM game_pending_messages WHERE claim_status='dead'
             AND claim_attempts=1 AND terminal_reason='inconsistent_identity' AND terminal_at=?1",
                    [START + 15_000],
                    |r| r.get::<_, i64>(0)
                )?,
                3
            );
            Ok(())
        })
        .await
        .unwrap();
    store.check().await.unwrap();
    assert_eq!(
        pending(&store.claim_pending("room", LEASE).await.unwrap().unwrap()).message_id,
        "first"
    );
}
