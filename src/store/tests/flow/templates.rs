use super::*;
use crate::message_templates;
use ::templates::{Entry, Key, Scope};
use std::assert_matches;
use templates_sqlite::{Operation, SqliteStore};

async fn published_game(store: &Arc<Store>, path: &std::path::Path) -> (Bot, TcpListener) {
    let (game, listener) = bot(store, &[]).await;
    let snapshot = message_templates::load(path).await.unwrap();
    (game.with_templates(snapshot), listener)
}

async fn publish(path: &std::path::Path, entries: impl IntoIterator<Item = Entry>) {
    let store = SqliteStore::open(path, message_templates::contract().unwrap())
        .await
        .unwrap();
    let mut bundle = store.snapshot().bundle().clone();
    bundle.id = "room-edit".into();
    bundle.entries.extend(entries);
    let op = Operation {
        expected_generation: 1,
        id: "test-publish".into(),
        actor: "tester".into(),
        reason: "room customization".into(),
    };
    store.publish(op, bundle).await.unwrap();
    store.close().await.unwrap();
}

fn entry(key: &str, scope: Scope, body: &str) -> Entry {
    Entry {
        key: Key::new(key, "ko", "plain"),
        scope,
        body: body.to_owned(),
    }
}

async fn waiting_snapshot(store: &Store) -> (String, String, Option<String>, Option<i64>) {
    store
        .db
        .read(|db| -> Result<_, Error> {
            Ok(db.query_one(
                "SELECT o.client_request_id, o.status, o.payload, c.chunks_sent
            FROM iris_reply_outbox AS o LEFT JOIN game_reply_chunk_cursor AS c ON c.reply_id=o.id
            WHERE o.phase='waiting'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?)
        })
        .await
        .unwrap()
}

async fn stage_waiting(size: usize) -> (tempfile::TempDir, Arc<Store>, std::path::PathBuf) {
    let (dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let path = dir.path().join("state/templates.db");
    message_templates::install(&path).await.unwrap();
    let body = "가".repeat(size);
    publish(
        &path,
        [entry("start.waiting", Scope::Room("room".into()), &body)],
    )
    .await;
    let (game, _) = published_game(&store, &path).await;
    admit_waiting(&store, &game, &body).await;
    (dir, store, path)
}

async fn admit_waiting(store: &Arc<Store>, game: &Bot, body: &str) {
    use crate::store::Incoming;
    admit(store, "resume", "/스자 시작 생물", "a").await;
    let claim = store.claim_inbox(budget().lease).await.unwrap().unwrap();
    let Incoming::Command(turn) = claim.decode("/스자").unwrap() else {
        panic!()
    };
    let text = game.messages(turn.scope.room()).fixed("start.waiting");
    assert_eq!(text, body);
    store.waiting(&claim, &turn, text).await.unwrap();
}

async fn send_waiting(store: &Arc<Store>, size: usize, accepted: usize, reissue: Option<bool>) {
    use crate::store::{Delivery, Publisher};
    for index in 0..accepted {
        let expected = if size == 501 && index == 0 {
            Delivery::Advanced
        } else {
            Delivery::Accepted
        };
        assert_eq!(Publisher::accept_waiting_chunk(store).await, expected);
    }
    if let Some(ack) = reissue {
        Publisher::reissue_waiting_chunk(store, if accepted == 1 { ":c1" } else { "" }, ack).await;
    }
}

async fn undo(path: &std::path::Path) {
    let templates = SqliteStore::open(path, message_templates::contract().unwrap())
        .await
        .unwrap();
    templates
        .rollback(
            Operation {
                expected_generation: 2,
                id: "restore".into(),
                actor: "tester".into(),
                reason: "undo".into(),
            },
            1,
        )
        .await
        .unwrap();
    templates.close().await.unwrap();
}

#[tokio::test]
async fn a_waiting_notice_without_its_admission_record_is_held_for_review() {
    for reissued in [false, true] {
        let (_dir, store, path) = stage_waiting(20).await;
        if reissued {
            crate::store::Publisher::reissue_waiting(&store, false).await;
        }
        store
            .test_execute("DELETE FROM game_waiting_admission")
            .await;
        std::assert_matches!(store.check().await, Err(Error::InvalidData));
        let (game, _) = published_game(&store, &path).await;
        store.advance_replay_clock();
        assert_eq!(
            game.inbox_once(budget()).await.unwrap(),
            Progress::Quarantined
        );
        crate::store::Publisher::review_waiting(&store).await;
        assert_eq!(waiting_snapshot(&store).await.1, "manual_review");
    }
}

#[tokio::test]
async fn a_stored_notice_of_the_retired_queue_is_still_sent() {
    use crate::store::{Delivery, Publisher, outbox};
    for phase in ["queued_waiting", "chain_waiting"] {
        let (_dir, store, _) = stage_waiting(20).await;
        store
            .write(sqlitedb::Priority::High, move |tx, _| {
                let base = outbox::request_id("resume", phase, 0, 0);
                let (thread, hash): (Option<String>, String) = tx.query_one(
                    "SELECT payload ->> 'threadId', payload_hash FROM iris_reply_outbox",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                let binding = serde_json::to_vec(&(&base, "room", &thread, &hash, 1_u32)).unwrap();
                tx.execute(
                    "UPDATE iris_reply_outbox SET phase = ?1, client_request_id = ?2",
                    [phase, base.as_str()],
                )?;
                tx.execute(
                    "UPDATE game_waiting_admission SET binding = ?1",
                    [crate::scope::digest(&binding)],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        store.check().await.unwrap();
        assert_eq!(
            Publisher::accept_waiting_chunk(&store).await,
            Delivery::Accepted
        );
    }
}

#[tokio::test]
async fn published_waiting_recovery_preserves_each_chunk_and_reissued_id() {
    for (size, accepted, reissue, rollback) in [
        (500, 1, None, false),
        (501, 0, None, false),
        (501, 1, None, false),
        (501, 2, None, false),
        (501, 1, Some(false), true),
        (501, 1, Some(true), true),
        (20, 0, Some(false), true),
        (20, 0, Some(true), true),
    ] {
        let (_dir, store, path) = stage_waiting(size).await;
        send_waiting(&store, size, accepted, reissue).await;
        let before = waiting_snapshot(&store).await;
        if rollback {
            undo(&path).await;
        }
        let (game, _) = published_game(&store, &path).await;
        store.advance_replay_clock();
        assert_eq!(
            game.inbox_once(budget()).await.unwrap(),
            Progress::Completed,
            "{size} {accepted} {reissue:?}"
        );
        assert_eq!(waiting_snapshot(&store).await, before);
        assert!(
            store
                .round(SCOPE.into(), "a".into())
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
    }
}

#[tokio::test]
async fn serving_pins_the_publication_and_selects_the_room_across_threads() {
    let (temp, store) = setup().await;
    let path = temp.path().join("state/templates.db");
    message_templates::install(&path).await.unwrap();
    let (old, _) = published_game(&store, &path).await;
    publish(
        &path,
        [
            entry("error.single_question", Scope::Global, "공통 {prefix}"),
            entry(
                "error.single_question",
                Scope::Room("room".into()),
                "우리 방 {prefix}",
            ),
            entry("start.waiting", Scope::Room("room".into()), "방 전용 대기"),
        ],
    )
    .await;
    let (new, _) = published_game(&store, &path).await;
    local(&store, &old, "old", "/스자 if 가, 나", "a").await;
    assert!(single_reply(&store, "old").await.contains("한 문항씩"));
    local(&store, &new, "new", "/스자 if 가, 나", "a").await;
    assert_eq!(single_reply(&store, "new").await, "우리 방 /스자");
    local(&store, &new, "first", "/스자 시작 생물", "a").await;
    assert_eq!(reply(&store, "first", "waiting").await, "방 전용 대기");
    assert_eq!(
        new.messages("other")
            .render("error.single_question", &[("prefix", "/스자")])
            .unwrap(),
        "공통 /스자"
    );
}

#[tokio::test]
async fn anonymous_display_names_use_the_room_override_in_each_thread() {
    let (temp, store) = setup().await;
    let path = temp.path().join("state/templates.db");
    message_templates::install(&path).await.unwrap();
    let room = Scope::Room("room".into());
    publish(
        &path,
        [
            entry("user.anonymous", room.clone(), "익명 참가자"),
            entry("error.user_blocked", room, "제한됨 {nickname}"),
        ],
    )
    .await;
    let (game, _) = bot(&store, &[("TWENTYQ_BLOCKED_USER_IDS", "room")]).await;
    let game = game.with_templates(message_templates::load(&path).await.unwrap());
    for thread in ["100", "101"] {
        let mut event = message(thread, "/스자 시작 생물");
        event["userId"] = "room".into();
        event["sender"] = " ".into();
        event["threadId"] = thread.into();
        assert_eq!(
            handler(&store).handle(signed(&event, thread)).await,
            StatusCode::OK
        );
        assert_eq!(
            game.inbox_once(budget()).await.unwrap(),
            Progress::Completed
        );
        assert_eq!(single_reply(&store, thread).await, "제한됨 익명 참가자");
    }
}

#[tokio::test]
async fn oversized_answer_after_judgment_is_quarantined_without_a_second_model_call() {
    let (temp, store) = setup().await;
    let path = temp.path().join("state/templates.db");
    message_templates::install(&path).await.unwrap();
    let room = Scope::Room("room".into());
    let entry_body = format!("{{number}} {{answer}} {}", "{question}".repeat(1000));
    publish(
        &path,
        [
            entry("status.entry", room.clone(), &entry_body),
            entry("status.latest", room, &"{entry}".repeat(300)),
        ],
    )
    .await;
    let (game, listener) = published_game(&store, &path).await;
    local(&store, &game, "start", "/스자 시작 생물", "a").await;
    admit(&store, "huge", "/스자 이 생물에게 날개가 있나요?", "a").await;
    let response = property("usually_no", 0.96).to_string();
    let (result, _) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(game.inbox_once(budget()), serve(listener, 200, &response))
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap(), Progress::Quarantined);
    assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
    assert!(
        store
            .round(SCOPE.into(), "a".into())
            .await
            .unwrap()
            .unwrap()
            .questions
            .is_empty()
    );
    let (claims, replies) = store.db.read(|db| -> Result<(i64, i64), Error> {
        Ok(db.query_one(
            "SELECT (SELECT COUNT(*) FROM iris_webhook_inbox WHERE model_started=1 AND terminal_reason='completion_payload_conflict'), (SELECT COUNT(*) FROM iris_reply_outbox WHERE message_id='huge' AND phase='reply')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?))
        )?)
    }).await.unwrap();
    assert_eq!((claims, replies), (1, 0));
}

#[tokio::test]
async fn unbound_scrubbed_waiting_row_with_mismatched_hash_is_rejected() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    admit(&store, "scrubbed", "/스자 시작 생물", "a").await;
    let claim = store.claim_inbox(budget().lease).await.unwrap().unwrap();
    let crate::store::Incoming::Command(turn) = claim.decode("/스자").unwrap() else {
        panic!()
    };
    store
        .write(sqlitedb::Priority::High, |tx, _| {
            tx.execute(
                include_str!("../../queries/admit_reply.sql"),
                params![
                    "scrubbed",
                    "waiting",
                    0,
                    "room",
                    "twentyq:v1:scrubbed:waiting:0",
                    "{}",
                    "0".repeat(64),
                    NOW,
                    NOW + 864_000_000,
                    NOW
                ],
            )?;
            tx.execute(
                "UPDATE iris_reply_outbox SET status='accepted', payload=NULL, attempts=1, first_attempt_at=created_at WHERE message_id='scrubbed'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let notice = message_templates::Messages::sample().fixed("start.waiting");
    assert_matches!(
        store.waiting(&claim, &turn, notice).await,
        Err(Error::Identity)
    );
}
