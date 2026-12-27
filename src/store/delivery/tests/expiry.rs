use super::*;

async fn mixed_backlog() -> (TempDir, Publisher) {
    let (dir, mut publisher) = setup_reply(vec![Reply::Text("답장".into())]).await;
    publisher.policy.horizon = Duration::from_secs(120);
    publisher.policy.retry_max = Duration::from_secs(60);
    publisher.store.test_execute("
        WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < 50050)
        INSERT INTO iris_reply_outbox(scope,message_id,phase,ordinal,room_id,client_request_id,
            payload,payload_hash,status,attempts,first_attempt_at,available_at,created_at,updated_at,expires_at)
        SELECT scope,'m'||i,phase,ordinal,room_id,'twentyq:v1:m'||i||':reply:0',payload,payload_hash,
            iif(i<50000,'pending','outcome_unknown'),i>=50000,iif(i>=50000,created_at,NULL),
            created_at+i,created_at,updated_at,expires_at
        FROM iris_reply_outbox CROSS JOIN ids WHERE message_id='msg';
        ANALYZE;
    ").await;
    advance(&publisher, 75_000);
    (dir, publisher)
}

#[tokio::test]
async fn mixed_backlog_expires_only_the_oldest_uncertain_replies_within_budget() {
    let (_dir, publisher) = mixed_backlog().await;
    let started = std::time::Instant::now();
    publisher.expire_due(sweep(50)).await.unwrap();
    println!(
        "SQLite {} mixed expiry {:?}",
        sqlitedb::rusqlite::version(),
        started.elapsed()
    );
    publisher
        .store
        .db
        .read(|db| -> Result<(), Error> {
            let totals = db.query_one(
                "SELECT count(*) FILTER (WHERE status='pending' AND attempts=0),
                    count(*) FILTER (WHERE terminal_reason='automatic_replay_ended' AND attempts=1),
                    count(*) FILTER (WHERE status='outcome_unknown' AND message_id='m50050')
             FROM iris_reply_outbox",
                [],
                |row| {
                    Ok((
                        row.get::<_, u32>(0)?,
                        row.get::<_, u32>(1)?,
                        row.get::<_, u32>(2)?,
                    ))
                },
            )?;
            assert_eq!(totals, (50_000, 50, 1));
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn exhausted_attempts_still_require_an_expired_lease_and_a_live_sweep() {
    let (_dir, mut publisher) = setup_reply(vec![help()]).await;
    publisher.policy.max_attempts = NonZeroU32::MIN;
    let attempt = claim_ready(&publisher).await;
    publisher
        .store
        .test_execute("UPDATE iris_reply_outbox SET available_at=created_at")
        .await;
    advance(&publisher, 59_999);
    publisher.expire_due(sweep(1)).await.unwrap();
    publisher
        .store
        .db
        .read(move |db| -> Result<(), Error> {
            assert!(db.query_one(
                "SELECT status='submitting' AND claim_token=?1 AND lease_until=?2 AND attempts=1
             FROM iris_reply_outbox",
                params![attempt.token, attempt.until],
                |row| row.get::<_, bool>(0)
            )?);
            Ok(())
        })
        .await
        .unwrap();
    advance(&publisher, 1);
    let cancelled = sweep(1);
    cancelled.stop.cancel();
    publisher.expire_due(cancelled).await.unwrap();
    publisher
        .expire_due(Sweep {
            end: tokio::time::Instant::now(),
            ..sweep(1)
        })
        .await
        .unwrap();
    assert_eq!(inspect(&publisher).await.0, "submitting");
    publisher.expire_due(sweep(1)).await.unwrap();
    assert_eq!(review_reason(&publisher).await, "automatic_replay_ended");
}

#[tokio::test]
async fn expiry_reconsiders_unblocked_replies_in_due_order() {
    let (_dir, publisher) = setup_reply(vec![
        Reply::Text("먼저".into()),
        Reply::Text("다음".into()),
        Reply::Text("셋째".into()),
        Reply::Text("마지막".into()),
    ])
    .await;
    publisher
        .store
        .test_execute(
            "
        UPDATE iris_reply_outbox SET expires_at=created_at+45000,available_at=created_at-ordinal;
        UPDATE iris_reply_outbox SET phase='chain_reply',ordinal=0,
            client_request_id='twentyq:v1:msg:chain_reply:0' WHERE ordinal=3;
    ",
        )
        .await;
    publisher.expire_due(sweep(3)).await.unwrap();
    publisher
        .store
        .db
        .read(|db| -> Result<(), Error> {
            let statuses: String = db.query_one(
                "SELECT group_concat(status, ',' ORDER BY id) FROM iris_reply_outbox",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(statuses, "dead,dead,dead,pending");
            Ok(())
        })
        .await
        .unwrap();
    publisher.expire_due(sweep(1)).await.unwrap();
    assert_nothing_due(&publisher).await;
}

#[tokio::test]
async fn first_expiry_commits_before_a_sparse_tail_exhausts_the_sweep() {
    let (_dir, publisher) = setup_reply(vec![Reply::Text("먼저".into())]).await;
    publisher.store.test_execute("
        WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < 4096)
        INSERT INTO iris_reply_outbox(scope,message_id,phase,ordinal,room_id,client_request_id,
            payload,payload_hash,available_at,created_at,updated_at,expires_at)
        SELECT scope,'m'||i,phase,ordinal,room_id,'twentyq:v1:m'||i||':reply:0',payload,payload_hash,
            created_at+i,created_at,updated_at,expires_at
        FROM iris_reply_outbox CROSS JOIN ids WHERE message_id='msg';
        UPDATE iris_reply_outbox SET expires_at=created_at+50000 WHERE message_id IN ('msg','m4096');
        ANALYZE;
    ").await;
    advance(&publisher, 5000);
    let [first, mut tail] = sweep(50).expiry_pages();
    let bounds = publisher
        .policy
        .expiry_bounds(NOW + 5000, i64::from(first.remaining))
        .unwrap();
    publisher
        .store
        .db
        .read(move |db| -> Result<(), Error> {
            let mut query = db.prepare(EXPIRING)?;
            let rows = query
                .query_map(bounds, Candidate::read)?
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(rows.len(), 1);
            assert!(query.get_status(sqlitedb::rusqlite::StatementStatus::VmStep) < 4096);
            Ok(())
        })
        .await
        .unwrap();
    assert!(publisher.expire_page(first).await.unwrap());
    tail.end = tokio::time::Instant::now();
    assert!(!publisher.expire_page(tail).await.unwrap());
    assert_eq!(inspect(&publisher).await.0, "dead");
    publisher
        .store
        .db
        .read(|db| -> Result<(), Error> {
            let pending: u32 = db.query_one(
                "SELECT count(*) FROM iris_reply_outbox WHERE status='pending'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(pending, 4096);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn failed_expiry_tail_keeps_the_first_commit() {
    let (_dir, publisher) =
        setup_reply(vec![Reply::Text("먼저".into()), Reply::Text("다음".into())]).await;
    publisher
        .store
        .test_execute(
            "
        UPDATE iris_reply_outbox SET expires_at=created_at+45000;
        CREATE TEMP TRIGGER block_second BEFORE UPDATE ON iris_reply_outbox
        WHEN NEW.ordinal=1 BEGIN SELECT RAISE(ABORT, 'fixture'); END;
    ",
        )
        .await;
    assert!(matches!(
        publisher.expire_due(sweep(50)).await,
        Err(Error::Sql(_))
    ));
    assert_eq!(inspect(&publisher).await.0, "dead");
}

#[tokio::test]
async fn overdue_scan_defers_one_candidate_and_rechecks_its_order_next_sweep() {
    let (_dir, publisher) = mixed_backlog().await;
    tokio::time::pause();
    let short = Sweep {
        end: tokio::time::Instant::now() + Duration::from_millis(1),
        ..sweep(1)
    };
    let candidates = publisher.expiry_candidates(1).await.unwrap();
    let head = candidates.first().unwrap();
    let first = head.id;
    let [at, end, horizon, attempts, id] =
        publisher.policy.expiry_bounds(NOW + 75_000, first).unwrap();
    let bounds = [
        at,
        end,
        horizon,
        attempts,
        id,
        head.available_at,
        head.created_at,
    ];
    publisher
        .store
        .db
        .read(move |db| -> Result<(), Error> {
            let mut query = db.prepare(RECHECK)?;
            assert!(query.exists(bounds)?);
            let steps = query.get_status(sqlitedb::rusqlite::StatementStatus::VmStep);
            println!("50k expiry recheck: {steps} VM steps");
            assert!(steps < 4096);
            Ok(())
        })
        .await
        .unwrap();
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(
        !publisher
            .settle_page(short, candidates, None)
            .await
            .unwrap()
    );
    tokio::time::resume();
    let cancelled = sweep(1);
    cancelled.stop.cancel();
    publisher.expire_due(cancelled).await.unwrap();
    assert_eq!(publisher.deferred_expiry().as_ref().unwrap().head.id, first);
    publisher.expire_due(sweep(1)).await.unwrap();
    assert!(publisher.deferred_expiry().is_none());

    let candidates = publisher.expiry_candidates(1).await.unwrap();
    assert_eq!(candidates.first().unwrap().available_at, NOW + 50001);
    let late = Sweep {
        end: tokio::time::Instant::now(),
        ..sweep(1)
    };
    assert!(!publisher.settle_page(late, candidates, None).await.unwrap());
    publisher
        .store
        .test_execute(
            "UPDATE iris_reply_outbox SET available_at=created_at+50003 WHERE message_id='m50001'",
        )
        .await;
    publisher.expire_due(sweep(1)).await.unwrap();
    publisher.store.db.read(|db| -> Result<(), Error> {
        let reviewed: String = db.query_one(
            "SELECT group_concat(message_id, ',' ORDER BY id) FROM iris_reply_outbox WHERE status='manual_review'",
            [], |row| row.get(0))?;
        assert_eq!(reviewed, "m50000,m50002");
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn following_chain_expiring_during_settlement_is_included_in_the_same_page() {
    let (_dir, publisher) =
        setup_reply(vec![Reply::Text("먼저".into()), Reply::Text("다음".into())]).await;
    publisher
        .store
        .test_execute(
            "
        UPDATE iris_reply_outbox SET expires_at=created_at+45000+ordinal;
        UPDATE iris_reply_outbox SET phase='chain_reply', ordinal=0,
            client_request_id='twentyq:v1:msg:chain_reply:0' WHERE ordinal=1;
    ",
        )
        .await;
    let candidates = publisher.expiry_candidates(2).await.unwrap();
    assert_eq!(candidates.len(), 1);
    let policy = publisher.policy;
    let prefix = publisher.prefix.clone();
    publisher
        .store
        .write(Priority::Normal, move |tx, clock| {
            let (outcomes, _) = settle_expiries(
                tx,
                || {
                    let now = clock.now()?;
                    clock.millis.store(NOW + 1, Ordering::Relaxed);
                    Ok(now)
                },
                policy,
                &prefix,
                candidates,
                sweep(2),
                None,
            )?;
            assert!(matches!(
                outcomes.as_slice(),
                [Delivery::Dead, Delivery::Dead]
            ));
            Ok(())
        })
        .await
        .unwrap();
    assert_nothing_due(&publisher).await;
}

#[tokio::test]
async fn interrupted_tail_discards_candidates_that_may_now_follow_an_unblocked_reply() {
    let (_dir, publisher) = setup_reply(vec![
        Reply::Text("먼저".into()),
        Reply::Text("후속".into()),
        Reply::Text("다른 메시지".into()),
    ])
    .await;
    publisher
        .store
        .test_execute(
            "
        UPDATE iris_reply_outbox SET expires_at=created_at+45000, available_at=created_at-2+ordinal;
        UPDATE iris_reply_outbox SET message_id='other', ordinal=0,
            client_request_id='twentyq:v1:other:reply:0' WHERE ordinal=2;
    ",
        )
        .await;
    let candidates = publisher.expiry_candidates(2).await.unwrap();
    assert_eq!(candidates.len(), 2);
    let policy = publisher.policy;
    let prefix = publisher.prefix.clone();
    publisher
        .store
        .write(Priority::Normal, move |tx, clock| {
            let limit = sweep(2);
            let stop = limit.stop.clone();
            let (outcomes, deferred) = settle_expiries(
                tx,
                || {
                    stop.cancel();
                    clock.now()
                },
                policy,
                &prefix,
                candidates,
                limit,
                None,
            )?;
            assert!(matches!(outcomes.as_slice(), [Delivery::Dead]));
            assert!(deferred.is_none());
            Ok(())
        })
        .await
        .unwrap();
    publisher.expire_due(sweep(1)).await.unwrap();
    publisher
        .store
        .db
        .read(|db| -> Result<(), Error> {
            let pending: String = db.query_one(
                "SELECT message_id FROM iris_reply_outbox WHERE status='pending'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(pending, "other");
            Ok(())
        })
        .await
        .unwrap();
}

async fn crossing_cutoff() -> (TempDir, Publisher) {
    let (dir, mut publisher) =
        setup_reply(vec![Reply::Text("나중".into()), Reply::Text("먼저".into())]).await;
    publisher.policy.horizon = Duration::from_secs(120);
    publisher.policy.retry_max = Duration::from_secs(60);
    publisher
        .store
        .test_execute(
            "
        UPDATE iris_reply_outbox SET status='outcome_unknown', attempts=1,
            first_attempt_at=created_at+1000, available_at=created_at+61000;
        UPDATE iris_reply_outbox SET message_id='earlier', ordinal=0,
            client_request_id='twentyq:v1:earlier:reply:0',
            first_attempt_at=created_at+2001, available_at=created_at+32001 WHERE ordinal=1;
    ",
        )
        .await;
    advance(&publisher, 76_000);
    (dir, publisher)
}

async fn assert_first_reviewed(publisher: &Publisher, expected: &'static str) {
    publisher
        .store
        .db
        .read(move |db| -> Result<(), Error> {
            let reviewed: String = db.query_one(
                "SELECT message_id FROM iris_reply_outbox WHERE status='manual_review' AND attempts=1
                 AND terminal_reason='automatic_replay_ended'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(reviewed, expected);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn deferred_expiry_yields_to_an_earlier_reply_at_its_replay_cutoff() {
    let (_dir, publisher) = crossing_cutoff().await;
    let candidates = publisher.expiry_candidates(1).await.unwrap();
    assert_eq!(candidates.first().unwrap().available_at, NOW + 61_000);
    let late = Sweep {
        end: tokio::time::Instant::now(),
        ..sweep(1)
    };
    assert!(!publisher.settle_page(late, candidates, None).await.unwrap());
    advance(&publisher, 1001);
    publisher.expire_due(sweep(1)).await.unwrap();
    assert_first_reviewed(&publisher, "earlier").await;
}

async fn wait_for_writer(publisher: &Publisher, cancel: bool) {
    let candidates = publisher.expiry_candidates(1).await.unwrap();
    let (ready, entered) = tokio::sync::oneshot::channel();
    let (release, resume) = mpsc::channel();
    let blocker = publisher.store.write(Priority::High, move |_, _| {
        ready.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(3)).unwrap();
        Ok(())
    });
    let test = async {
        entered.await.unwrap();
        let limit = Sweep {
            end: tokio::time::Instant::now() + Duration::from_millis(10),
            ..sweep(1)
        };
        let end = limit.end;
        let stop = limit.stop.clone();
        let pending = publisher.settle_page(limit, candidates, None);
        tokio::pin!(pending);
        tokio::select! {
            biased;
            result = &mut pending => panic!("writer did not wait: {result:?}"),
            () = tokio::time::sleep_until(end) => {}
        }
        if cancel {
            stop.cancel();
        }
        release.send(()).unwrap();
        assert!(!pending.await.unwrap());
    };
    let (result, ()) = tokio::join!(blocker, test);
    result.unwrap();
}

#[tokio::test]
async fn cancelling_a_late_scan_or_writer_wait_skips_deferral() {
    let (_dir, publisher) = crossing_cutoff().await;
    let candidates = publisher.expiry_candidates(1).await.unwrap();
    let limit = sweep(1);
    limit.stop.cancel();
    assert!(
        !publisher
            .settle_page(limit, candidates, None)
            .await
            .unwrap()
    );
    assert!(publisher.deferred_expiry().is_none());
    wait_for_writer(&publisher, true).await;
    assert!(publisher.deferred_expiry().is_none());
}

#[tokio::test]
async fn writer_wait_defers_expiry_without_losing_the_head() {
    let (_dir, publisher) = crossing_cutoff().await;
    wait_for_writer(&publisher, false).await;
    assert!(publisher.deferred_expiry().is_some());
    advance(&publisher, 1000);
    publisher.expire_due(sweep(1)).await.unwrap();
    assert_first_reviewed(&publisher, "msg").await;
}
