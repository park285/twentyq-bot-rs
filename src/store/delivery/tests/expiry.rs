use super::*;

#[tokio::test]
async fn mixed_backlog_expires_only_the_oldest_uncertain_replies_within_budget() {
    let (_dir, mut publisher) = setup_reply(vec![Reply::Text("답장".into())]).await;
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
        Reply::Text("마지막".into()),
    ])
    .await;
    publisher
        .store
        .test_execute(
            "
        UPDATE iris_reply_outbox SET expires_at=created_at+45000,available_at=created_at-ordinal;
        UPDATE iris_reply_outbox SET phase='chain_reply',ordinal=0,
            client_request_id='twentyq:v1:msg:chain_reply:0' WHERE ordinal=2;
    ",
        )
        .await;
    publisher.expire_due(sweep(2)).await.unwrap();
    publisher
        .store
        .db
        .read(|db| -> Result<(), Error> {
            let statuses: String = db.query_one(
                "SELECT group_concat(status, ',' ORDER BY id) FROM iris_reply_outbox",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(statuses, "dead,dead,pending");
            Ok(())
        })
        .await
        .unwrap();
    publisher.expire_due(sweep(1)).await.unwrap();
    assert_nothing_due(&publisher).await;
}
