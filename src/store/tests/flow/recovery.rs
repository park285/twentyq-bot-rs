use super::*;
use crate::message_templates::sample;
use crate::store::Incoming;

#[tokio::test]
async fn renewal_contention_is_counted_without_reissuing_a_paid_question() {
    let (_temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, listener) = bot(&store, &[]).await;
    local(&store, &game, ("start", "/스자 시작 생물"), "a").await;
    admit(&store, "ask", "/스자 동물인가요", "a").await;
    let limits = Budget {
        lease: Duration::from_millis(450),
        settlement: Duration::from_millis(40),
        ..budget()
    };
    let model = async {
        wait_for_paid_question(&store).await;
        hold_through_renewal(&store).await;
        serve(listener, 200, &property("yes", 0.95).to_string()).await;
    };
    let (progress, ()) = tokio::time::timeout(Duration::from_secs(6), async {
        tokio::join!(game.inbox_once(limits), model)
    })
    .await
    .unwrap();
    assert_eq!(progress.unwrap(), Progress::Completed);
    assert_eq!(game.inbox_once(limits).await.unwrap(), Progress::Idle);
    assert_eq!(
        store
            .round(SCOPE.into(), "a".into())
            .await
            .unwrap()
            .unwrap()
            .questions
            .len(),
        1
    );
}

#[tokio::test]
async fn contention_on_the_processing_notice_does_not_discard_the_running_paid_question() {
    let (temp, store) = setup().await;
    let (decisions, listener) =
        crate::decisions::tests::local_client_with_production_deadline().await;
    let game = bot_with(&store, &[], decisions);
    local(&store, &game, ("start", "/스자 시작 생물"), "a").await;
    admit(&store, "ask", "/스자 동물인가요", "a").await;
    let limits = Budget {
        lease: Duration::from_secs(60),
        attempt: Duration::from_secs(30),
        ..budget()
    };
    let model = async {
        wait_for_paid_question(&store).await;
        block_processing_notice(&store, &temp.path().join("state/game.db")).await;
        serve(listener, 200, &property("yes", 0.95).to_string()).await;
    };
    let (progress, ()) = Box::pin(tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(game.inbox_once(limits), model)
    }))
    .await
    .unwrap();
    assert_eq!(progress.unwrap(), Progress::Completed);
    assert_eq!(store.activity.contention.load(Ordering::Relaxed), 1);
    assert_answered_without_notice(&store).await;
}

async fn block_processing_notice(store: &Store, path: &std::path::Path) {
    let blocker = sqlitedb::rusqlite::Connection::open(path).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5)).await;
    tokio::time::resume();
    let _ = tokio::time::timeout(Duration::from_secs(7), wait_for_contention(store)).await;
    blocker.execute_batch("ROLLBACK").unwrap();
}

async fn assert_answered_without_notice(store: &Store) {
    let answered = store
        .db
        .read(|db| -> Result<bool, Error> {
            Ok(db.query_one(
                "SELECT EXISTS(SELECT 1 FROM iris_webhook_inbox WHERE message_id=?1 AND status='completed')
                AND EXISTS(SELECT 1 FROM iris_reply_outbox WHERE phase='reply' AND message_id='ask')
                AND NOT EXISTS(SELECT 1 FROM iris_reply_outbox WHERE phase='waiting' AND message_id='ask')
                AND (SELECT count(*) FROM game_runtime_history)=1",
                [crate::scope::token("ask")],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert!(answered);
}

async fn wait_for_contention(store: &Store) {
    while store.activity.contention.load(Ordering::Relaxed) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn wait_for_paid_question(store: &Store) {
    while !store
        .db
        .read(|db| -> Result<bool, Error> {
            Ok(db.query_one(
                "SELECT EXISTS(SELECT 1 FROM iris_webhook_inbox WHERE model_started=1)",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap()
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn hold_through_renewal(store: &Store) {
    let (release, wait) = std::sync::mpsc::channel();
    let hold = store.write(sqlitedb::Priority::Normal, move |_, _| {
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(())
    });
    let observe = async {
        let observed =
            tokio::time::timeout(Duration::from_secs(2), wait_for_contention(store)).await;
        release.send(()).unwrap();
        observed
    };
    let (result, observed) = tokio::join!(hold, observe);
    result.unwrap();
    observed.unwrap();
}

async fn reserve_start(store: &Arc<Store>, id: &str) {
    admit(store, id, "/스자 시작 생물", "a").await;
    let claim = store.claim_inbox(budget().lease).await.unwrap().unwrap();
    let Incoming::Command(turn) = claim.decode("/스자").unwrap() else {
        panic!()
    };
    store
        .waiting(&claim, &turn, sample().waiting("start.waiting"))
        .await
        .unwrap();
}

#[tokio::test]
async fn resumed_start_preserves_accepted_and_outstanding_reissues() {
    resume_reissued(false).await;
    resume_reissued(true).await;
}

async fn resume_reissued(accepted: bool) {
    let (_temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, _) = bot(&store, &[]).await;
    reserve_start(&store, "resume").await;
    crate::store::Publisher::reissue_waiting(&store, accepted).await;
    store.advance_replay_clock();
    assert_eq!(
        game.inbox_once(budget()).await.unwrap(),
        Progress::Completed
    );
    check_resumed(&store, &game, accepted).await;
}

async fn check_resumed(store: &Store, game: &Bot, accepted: bool) {
    assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
    store
        .db
        .read(move |db| -> Result<(), Error> {
            let same: bool = db.query_one(
                "SELECT
                (SELECT count(*) FROM iris_reply_outbox)=2
                AND EXISTS (SELECT 1 FROM iris_reply_outbox WHERE phase='waiting'
                  AND status=?1 AND client_request_id='twentyq:v1:resume:waiting:0:r1'
                  AND first_attempt_at=?2 AND attempts=?3 AND payload_divergence_seen=0)
                AND (SELECT count(*) FROM game_runtime_sessions)=1
                AND (SELECT total_games_started FROM user_stats)=1",
                params![
                    if accepted {
                        "accepted"
                    } else {
                        "retryable_pre_dispatch"
                    },
                    NOW,
                    1 + i64::from(accepted)
                ],
                |r| r.get(0),
            )?;
            assert!(same);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_reissued_notice_requires_the_original_binding_even_after_scrubbing() {
    for (accepted, publisher_first) in [(false, true), (false, false), (true, false)] {
        let (_dir, store) = setup().await;
        store.clock.millis.store(NOW, Ordering::Relaxed);
        let (game, _) = bot(&store, &[]).await;
        reserve_start(&store, "resume").await;
        crate::store::Publisher::reissue_waiting(&store, accepted).await;
        store.write(sqlitedb::Priority::High, |tx,_| {
            let payload = r#"{"chatId":"room","type":"waiting","text":"무관한 대기 안내"}"#;
            tx.execute("UPDATE iris_reply_outbox SET payload=iif(payload IS NULL,NULL,?1),payload_hash=?2",
                sqlitedb::rusqlite::params![payload, crate::scope::digest(payload.as_bytes())])?;
            Ok(())
        }).await.unwrap();
        store.advance_replay_clock();
        if !accepted {
            assert!(matches!(store.check().await, Err(Error::InvalidData)));
        }
        if publisher_first {
            crate::store::Publisher::review_waiting(&store).await;
        }
        quarantined_start(&store, &game, "tampered waiting identity").await;
        if !accepted && !publisher_first {
            crate::store::Publisher::review_waiting(&store).await;
        }
    }
}

#[tokio::test]
async fn foreign_id_and_divergent_reissue_never_resume_the_game() {
    for sql in [
        "UPDATE iris_reply_outbox SET status='accepted',payload=NULL,room_id=''",
        "UPDATE iris_reply_outbox SET client_request_id='twentyq:v1:different:waiting:0:r1'",
        "UPDATE iris_reply_outbox SET status='manual_review',terminal_reason='unmatched_request_id'",
        "UPDATE iris_reply_outbox SET client_request_id='twentyq:v1:resume:waiting:0:r1',attempts=2,first_attempt_at=created_at,status='manual_review',terminal_reason='unmatched_request_id'",
        "UPDATE iris_reply_outbox SET client_request_id='twentyq:v1:resume:waiting:0:r1'",
        "UPDATE iris_reply_outbox SET client_request_id='twentyq:v1:resume:waiting:0:r1',attempts=1",
        "UPDATE iris_reply_outbox SET client_request_id='twentyq:v1:resume:waiting:0:r1',attempts=1,first_attempt_at=created_at",
        "UPDATE iris_reply_outbox SET client_request_id='twentyq:v1:resume:waiting:0:r1',attempts=1,first_attempt_at=created_at,status='accepted'",
        "UPDATE iris_reply_outbox SET client_request_id='twentyq:v1:resume:waiting:0:r2',attempts=1,first_attempt_at=created_at",
        "UPDATE iris_reply_outbox SET status='outcome_unknown',attempts=1",
        "UPDATE iris_reply_outbox SET attempts=4294967295",
    ] {
        let (_temp, store) = setup().await;
        let (game, _) = bot(&store, &[]).await;
        reserve_start(&store, "resume").await;
        store.test_execute(sql).await;
        store.advance_replay_clock();
        quarantined_start(&store, &game, sql).await;
        assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
    }
}

async fn invalid_round(store: &Arc<Store>, game: &Bot) {
    local(store, game, ("start", "/스자 시작 생물"), "a").await;
    store.test_execute(r#"INSERT INTO game_runtime_history(game,chat_id,item,expires_at,created_at)
        SELECT game,chat_id,'{"questionNumber":1,"question":"기록","answer":"unknown","isChain":false}',expires_at,created_at
        FROM game_runtime_sessions"#).await;
    assert!(matches!(store.check().await, Err(Error::InvalidData)));
}

#[tokio::test]
async fn invalid_stored_player_text_is_quarantined_without_stopping_the_worker() {
    let (_temp, store) = setup().await;
    let (game, _) = bot(&store, &[]).await;
    local(&store, &game, ("start", "/스자 시작 생물"), "a").await;
    store
        .test_execute("UPDATE game_runtime_players SET sender=CAST(x'80' AS TEXT)")
        .await;
    admit(&store, "status", "/스자 현황", "a").await;
    assert_eq!(
        game.inbox_once(budget()).await.unwrap(),
        Progress::Quarantined
    );
    assert!(matches!(store.check().await, Err(Error::InvalidData)));
    local(&store, &game, ("help", "/스자 모델"), "b").await;
}

#[tokio::test]
async fn damaged_round_is_quarantined_without_stopping_other_scopes() {
    let (_temp, store) = setup().await;
    let (game, listener) = bot(&store, &[]).await;
    invalid_round(&store, &game).await;
    admit(&store, "ask", "/스자 질문 생물인가요?", "a").await;
    assert_eq!(
        game.inbox_once(budget()).await.unwrap(),
        Progress::Quarantined
    );
    let mut next = message("next", "/스자 시작 생물");
    next["threadId"] = "200".into();
    assert_eq!(
        handler(&store).handle(signed(&next, "next")).await,
        StatusCode::OK
    );
    assert_eq!(
        game.inbox_once(budget()).await.unwrap(),
        Progress::Completed
    );
    assert!(reply(&store, "next", "reply").await.contains("생물"));
    assert!(
        tokio::time::timeout(Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
    store
        .db
        .read(|db| -> Result<(), Error> {
            let isolated: bool = db.query_one(
                "SELECT
            EXISTS(SELECT 1 FROM iris_webhook_inbox WHERE status='manual_review' AND model_started=0
                AND terminal_reason='completion_payload_conflict' AND payload->>'messageId'='ask')
            AND NOT EXISTS(SELECT 1 FROM iris_reply_outbox WHERE message_id='ask')
            AND NOT EXISTS(SELECT 1 FROM scope_leases)
            AND (SELECT count(*) FROM game_runtime_history)=1",
                [],
                |r| r.get(0),
            )?;
            assert!(isolated);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn independent_commands_do_not_deserialize_damaged_round_history() {
    let (_dir, store) = setup().await;
    let (game, _) = bot(&store, &[("ADMIN_USER_IDS", "admin")]).await;
    invalid_round(&store, &game).await;
    local(&store, &game, ("model", "/스자 모델"), "a").await;
    assert!(reply(&store, "model", "reply").await.contains("gemini"));
    local(&store, &game, ("stats", "/스자 전적"), "a").await;
    assert!(reply(&store, "stats", "reply").await.contains("총 0판"));
    assert!(matches!(store.check().await, Err(Error::InvalidData)));
    local(&store, &game, ("reset", "/스자 관리자 전체삭제"), "admin").await;
    store.check().await.unwrap();
}

#[tokio::test]
async fn force_end_preserves_uncertain_calls_until_retention_or_explicit_reset() {
    for recover_first in [false, true] {
        let (_dir, store) = setup().await;
        store.clock.millis.store(NOW, Ordering::Relaxed);
        let (game, listener) = bot(&store, &[("ADMIN_USER_IDS", "admin")]).await;
        local(&store, &game, ("s", "/스자 시작 생물"), "a").await;
        admit_legacy(&store, "chain", "/스자 if 생물인가요, 물에 사나요", "a").await;
        evaluate(&game, listener, &property("yes", 0.95), false).await;
        let claim = store
            .claim_pending(SCOPE, budget().lease)
            .await
            .unwrap()
            .unwrap();
        store.begin_model(&claim).await.unwrap();
        drop(claim);
        store.advance_replay_clock();
        if recover_first {
            assert_eq!(
                game.pending_once(SCOPE, budget()).await.unwrap(),
                Progress::Quarantined
            );
        }
        local(&store, &game, ("end", "/스자 관리자 강제종료"), "admin").await;
        assert_eq!(
            game.pending_once(SCOPE, budget()).await.unwrap(),
            Progress::Idle
        );
        assert_eq!(uncertain_calls(&store).await, 1);
        local(&store, &game, ("reset", "/스자 관리자 전체삭제"), "admin").await;
        assert_eq!(uncertain_calls(&store).await, 0);
    }
}

async fn uncertain_calls(store: &Store) -> i64 {
    let expiry = store.now().unwrap() + i64::try_from(budget().dead_retention.as_millis()).unwrap();
    store.db.read(move |db| -> Result<i64, Error> {
        Ok(db.query_one("SELECT count(*) FROM game_pending_messages WHERE claim_status='dead' AND model_started=1
            AND terminal_reason='callback_timeout_uncertain' AND claim_token IS NULL AND expires_at=?1",
            [expiry], |r|r.get(0))?)
    }).await.unwrap()
}

#[tokio::test]
async fn an_escaped_legacy_waiting_hash_is_valid_after_reissue() {
    let (_dir, store) = setup().await;
    let (game, _) = bot(&store, &[]).await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let mut start = message("resume", "/스자 시작 생물");
    start["room"] = "A<&>B".into();
    assert_eq!(
        handler(&store).handle(signed(&start, "resume")).await,
        StatusCode::OK
    );
    let job = store.claim_inbox(budget().lease).await.unwrap().unwrap();
    let Incoming::Command(turn) = job.decode("/스자").unwrap() else {
        panic!()
    };
    store
        .waiting(&job, &turn, sample().waiting("start.waiting"))
        .await
        .unwrap();
    store
        .write(sqlitedb::Priority::High, |tx, _| {
            let raw: String =
                tx.query_one("SELECT payload FROM iris_reply_outbox", [], |r| r.get(0))?;
            let escaped = raw.replace("<&>", r"\u003c\u0026\u003e");
            assert_ne!(raw, escaped);
            tx.execute(
                "UPDATE iris_reply_outbox SET payload_hash=?1",
                [crate::scope::digest(escaped.as_bytes())],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    crate::store::Publisher::reissue_waiting(&store, true).await;
    store.advance_replay_clock();
    assert_eq!(
        game.inbox_once(budget()).await.unwrap(),
        Progress::Completed
    );
    check_resumed(&store, &game, true).await;
}

#[tokio::test]
async fn an_out_of_range_imported_chain_is_quarantined_before_generating_replies() {
    let (_dir, store) = super::super::imported().await;
    let (game, _) = bot(&store, &[]).await;
    store.test_execute("UPDATE game_pending_messages SET payload=json_set(payload,
        '$.isChainBatch',json('true'),'$.chainStep',1073741824,'$.batchQuestions',json_array('정답 고양이'))").await;
    assert_eq!(
        game.pending_once("room", budget()).await.unwrap(),
        Progress::Quarantined
    );
    assert_eq!(
        game.pending_once("room", budget()).await.unwrap(),
        Progress::Idle
    );
    assert!(
        store
            .round("room".into(), "u1".into())
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn unrepresentable_counters_remain_local_to_their_game_or_report() {
    let (_dir, store) = setup().await;
    let (game, _) = bot(&store, &[]).await;
    local(&store, &game, ("start", "/스자 시작 생물"), "u1").await;
    store
        .test_execute(
            "UPDATE user_stats SET total_games_started=4294967296,total_games_completed=4294967296;
        INSERT OR REPLACE INTO game_runtime_hint_counts(game,chat_id,count,expires_at,updated_at)
        SELECT game,chat_id,4294967296,expires_at,updated_at FROM game_runtime_sessions",
        )
        .await;
    local(&store, &game, ("stats", "/스자 전적"), "u1").await;
    assert!(reply(&store, "stats", "reply").await.contains("오류"));
    admit(&store, "status", "/스자 현황", "u1").await;
    assert_eq!(
        game.inbox_once(budget()).await.unwrap(),
        Progress::Quarantined
    );
    local(&store, &game, ("model", "/스자 모델"), "u2").await;
    assert!(reply(&store, "model", "reply").await.contains("gemini"));
}

#[tokio::test]
async fn oversized_attempts_cannot_poison_a_claim_batch_or_lose_a_paid_call() {
    for marked in [false, true] {
        let (_temp, store) = setup().await;
        let (game, _) = bot(&store, &[]).await;
        admit(&store, "bad", "/스자 모델", "a").await;
        let attempts = if marked {
            i64::MAX
        } else {
            i64::from(u32::MAX)
        };
        store
            .write(sqlitedb::Priority::Normal, move |tx, _| {
                tx.execute(
                    "UPDATE iris_webhook_inbox SET attempts=?1,model_started=?2",
                    params![attempts, marked],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let mut next = message("ok", "/스자 모델");
        next["threadId"] = "200".into();
        assert_eq!(
            handler(&store).handle(signed(&next, "ok")).await,
            StatusCode::OK
        );
        assert!(matches!(store.check().await, Err(Error::InvalidData)));
        let jobs = store
            .claim_heads(
                budget().lease,
                5,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(jobs.len(), 2);
        for job in jobs {
            game.run(Some(job), budget()).await.unwrap();
        }
        store.db.read(move |db| -> Result<(),Error> {
            let record:bool = db.query_one("SELECT
            EXISTS(SELECT 1 FROM iris_webhook_inbox WHERE status='manual_review' AND model_started=?1
              AND (terminal_reason='callback_timeout_uncertain')=?1)
            AND EXISTS(SELECT 1 FROM iris_webhook_inbox WHERE status='completed')
            AND NOT EXISTS(SELECT 1 FROM scope_leases)", [marked], |r|r.get(0))?;
            assert!(record);
            Ok(())
        }).await.unwrap();
    }
}

#[tokio::test]
async fn preparation_timeouts_before_the_reservation_use_the_bounded_question_budget() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    crate::store::tests::queue_question(&store, "room", "/스자 동물인가요").await;
    let (game, _listener) = bot(&store, &[]).await;
    let limits = Budget {
        max_attempts: 4_u32.try_into().unwrap(),
        retry_max: Duration::from_millis(1500),
        ..budget()
    };
    for (elapsed, delay) in [(0, 1000), (1000, 1500), (2500, 1500), (4000, 0)] {
        store.clock.millis.store(NOW + elapsed, Ordering::Relaxed);
        let claim = store
            .claim_pending("room", limits.lease)
            .await
            .unwrap()
            .unwrap();
        timeout_before_reading_the_round(&store, &game, claim, limits).await;
        let due = NOW + elapsed + delay;
        store.db.read(move |db| -> Result<(),Error> {
            let valid:bool=db.query_one("SELECT model_started=0 AND NOT EXISTS(SELECT 1 FROM scope_leases)
              AND CASE WHEN ?1=0 THEN claim_status='dead' AND terminal_reason='attempts_exhausted_uncertain'
                    ELSE claim_status='claimed' AND lease_until=?2 END
              FROM game_pending_messages",params![delay,due],|r|r.get(0))?;
            assert!(valid);
            Ok(())
        }).await.unwrap();
        store.clock.millis.store(due - 1, Ordering::Relaxed);
        assert!(
            store
                .claim_pending("room", limits.lease)
                .await
                .unwrap()
                .is_none()
        );
    }
}

async fn timeout_before_reading_the_round(
    store: &Arc<Store>,
    game: &Bot,
    claim: crate::store::Claim,
    limits: Budget,
) {
    let mut blocked = Vec::new();
    for _ in 0..sqlitedb::Options::default().read_connections {
        let db = Arc::clone(store);
        let (entered, held) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let reader = tokio::spawn(async move {
            db.db
                .read(move |_| -> Result<(), Error> {
                    entered.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(10)).unwrap();
                    Ok(())
                })
                .await
        });
        held.await.unwrap();
        blocked.push((release, reader));
    }
    let result = expire_attempt(game, claim, limits).await;
    for (release, reader) in blocked {
        release.send(()).unwrap();
        reader.await.unwrap().unwrap();
    }
    assert!(matches!(result, Err(crate::bot::Error::Timeout)));
}

async fn expire_attempt(
    game: &Bot,
    claim: crate::store::Claim,
    limits: Budget,
) -> Result<Progress, crate::bot::Error> {
    let run = game.run(Some(claim), limits);
    tokio::pin!(run);
    tokio::time::pause();
    assert!(
        std::future::poll_fn(|cx| std::task::Poll::Ready(run.as_mut().poll(cx).is_pending())).await
    );
    tokio::time::advance(limits.attempt + Duration::from_millis(5)).await;
    tokio::time::resume();
    run.await
}

#[tokio::test]
async fn a_paid_call_expiring_while_in_flight_is_not_replayed_or_settled_by_the_old_worker() {
    let (_temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, listener) = bot(&store, &[]).await;
    local(&store, &game, ("start", "/스자 시작 생물"), "a").await;
    admit(&store, "lost", "/스자 동물인가요", "a").await;
    let outstanding = async {
        wait_for_paid_question(&store).await;
        store.advance_replay_clock();
        assert_eq!(
            game.inbox_once(budget()).await.unwrap(),
            Progress::Quarantined
        );
        serve(listener, 200, &property("yes", 0.95).to_string()).await;
    };
    let (old, ()) = Box::pin(tokio::time::timeout(Duration::from_secs(6), async {
        tokio::join!(game.inbox_once(budget()), outstanding)
    }))
    .await
    .unwrap();
    assert!(matches!(old, Err(crate::bot::Error::State(Error::Fenced))));
    assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
    store
        .db
        .read(|db| -> Result<(), Error> {
            let protected: bool = db.query_one(
                "SELECT
          EXISTS(SELECT 1 FROM iris_webhook_inbox WHERE model_started=1 AND status='manual_review'
                AND terminal_reason='callback_timeout_uncertain')
          AND NOT EXISTS(SELECT 1 FROM iris_reply_outbox WHERE message_id='lost' AND phase='reply')
          AND NOT EXISTS(SELECT 1 FROM game_runtime_history)
          AND NOT EXISTS(SELECT 1 FROM scope_leases)",
                [],
                |r| r.get(0),
            )?;
            assert!(protected);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn invalid_active_notice_never_resumes_regardless_of_worker_order() {
    for sql in [
        "UPDATE iris_reply_outbox SET payload_hash=printf('%064x',1)",
        "UPDATE iris_reply_outbox SET payload=json_set(payload,'$.text','다른 안내')",
        "UPDATE iris_reply_outbox SET room_id='another-room'",
        "UPDATE iris_reply_outbox SET attempts=4294967295",
        "UPDATE iris_reply_outbox SET first_attempt_at=expires_at+1,attempts=2,status='outcome_unknown'",
        "UPDATE iris_reply_outbox SET first_attempt_at=updated_at+1",
    ] {
        for publisher_first in [false, true] {
            let (_temp, store) = setup().await;
            let (game, _) = bot(&store, &[]).await;
            corrupt_waiting(&store, sql).await;
            Box::pin(inspect_notice_order(&store, &game, publisher_first, sql)).await;
            store.check().await.unwrap();
        }
    }
}

async fn inspect_notice_order(store: &Arc<Store>, game: &Bot, publisher_first: bool, sql: &str) {
    let publisher = crate::store::Publisher::review_waiting(store);
    let inbox = quarantined_start(store, game, sql);
    if publisher_first {
        publisher.await;
        inbox.await;
    } else {
        inbox.await;
        publisher.await;
    }
}

async fn corrupt_waiting(store: &Arc<Store>, sql: &'static str) {
    store.clock.millis.store(NOW, Ordering::Relaxed);
    reserve_start(store, "resume").await;
    crate::store::Publisher::reissue_waiting(store, false).await;
    store.test_execute(sql).await;
    store.advance_replay_clock();
    assert!(
        matches!(store.check().await, Err(Error::InvalidData)),
        "{sql}"
    );
}

async fn quarantined_start(store: &Store, game: &Bot, sql: &str) {
    assert_eq!(
        game.inbox_once(budget()).await.unwrap(),
        Progress::Quarantined,
        "{sql}"
    );
    assert!(
        store
            .round(SCOPE.into(), "a".into())
            .await
            .unwrap()
            .is_none()
    );
}
