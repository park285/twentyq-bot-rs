use super::*;
use crate::store::tests::setup;
use std::sync::atomic::Ordering;
use time::format_description::well_known::Rfc3339;

const NOW: i64 = 1_800_000_000_000;

#[tokio::test]
async fn runtime_cleanup_shares_one_transaction_budget_across_tables() {
    let (_dir, store) = setup().await;
    store.write(Priority::Normal, |tx, _| {
        tx.execute_batch(
            "WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<499)
             INSERT INTO iris_nonce(scope,nonce_key,expires_at,created_at) SELECT 'twentyq','nonce-'||n,1,1 FROM seq;
             WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<500)
             INSERT INTO iris_webhook_inbox(scope,message_id,ordering_key,payload,status,available_at,created_at,updated_at,terminal_at)
             SELECT 'twentyq',format('sha256:%064x',n),format('sha256:%064x',n),'{}','completed',0,0,0,1 FROM seq;"
        )?;
        let queue = VecDeque::from([include_str!("../queries/expire/iris_nonce.sql"), include_str!("../queries/expire/inbox_completed.sql")]);
        let (deleted, pending) = purge_round(tx, queue, NOW, MAX_PER_TICK)?;
        assert_eq!(deleted, 500);
        assert_eq!(tx.query_one("SELECT COUNT(*) FROM iris_webhook_inbox", [], |r| r.get::<_, i64>(0))?, 499);
        assert_eq!(pending.len(), 1);
        Ok(())
    }).await.unwrap();
    store.clock.millis.store(NOW, Ordering::Relaxed);
    assert_eq!(store.cleanup().await.unwrap().deleted, 499);
}

#[tokio::test]
async fn bounded_cleanup_yields_to_all_tables_and_preserves_unsent_work() {
    let (_temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    seed_backlog(&store).await;
    let first = store.cleanup().await.unwrap();
    assert_eq!(
        first,
        Cleanup {
            deleted: 8000,
            backlogged: 1
        }
    );
    assert_survivors(&store).await;
    assert_eq!(
        store.cleanup().await.unwrap(),
        Cleanup {
            deleted: 18,
            backlogged: 0
        }
    );
    assert_eq!(store.cleanup().await.unwrap(), Cleanup::default());
}

async fn seed_backlog(store: &Store) {
    store.write(Priority::Normal,|tx,_|{
        tx.execute_batch("
                WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<8017)
                INSERT INTO iris_nonce(scope,nonce_key,expires_at,created_at) SELECT 'twentyq','nonce-'||n,1,1 FROM seq;
                WITH states(s) AS (VALUES ('manual_review'), ('accepted'), ('outcome_unknown'), ('retryable_pre_dispatch'))
                INSERT INTO iris_reply_outbox(scope,message_id,phase,ordinal,room_id,client_request_id,payload,payload_hash,status,available_at,created_at,updated_at,expires_at,terminal_reason)
                SELECT 'twentyq',s,'reply',0,'room','request-'||s,'{}',format('%064x',1),s,0,0,0,1,iif(s='manual_review','review',NULL) FROM states;
            ")?;
        Ok(())
    }).await.unwrap();
}

async fn assert_survivors(store: &Store) {
    store
        .db
        .read(|db| -> Result<_, Error> {
            assert_eq!(
                db.query_one(
                    "SELECT COUNT(*) FROM iris_reply_outbox WHERE status <> 'accepted'",
                    [],
                    |r| r.get::<_, i64>(0)
                )?,
                3
            );
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn terminal_inbox_retention_is_longer_than_iris_admission() {
    let (_temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    store
        .write(Priority::Normal, |tx, _| seed_terminals(tx))
        .await
        .unwrap();
    assert_eq!(store.cleanup().await.unwrap().deleted, 0);
    store.clock.millis.fetch_add(1, Ordering::Relaxed);
    assert_eq!(store.cleanup().await.unwrap().deleted, 2);
}

fn seed_terminals(tx: &Transaction<'_>) -> Result<(), Error> {
    for (i, status, days, reason) in [
        (1, "completed", 8, None),
        (2, "manual_review", 30, Some("callback_timeout_uncertain")),
    ] {
        tx.execute("INSERT INTO iris_webhook_inbox(scope,message_id,ordering_key,payload,status,available_at,created_at,updated_at,terminal_at,terminal_reason) VALUES ('twentyq',format('sha256:%064x',?1),format('sha256:%064x',?1),'{}',?2,0,0,0,?3,?4)",params![i,status,NOW-days*86_400_000_i64+1,reason])?;
    }
    Ok(())
}

#[tokio::test]
async fn leap_day_is_normalized_and_retention_excludes_the_exact_cutoff() {
    let millis = |raw| {
        i64::try_from(
            OffsetDateTime::parse(raw, &Rfc3339)
                .unwrap()
                .unix_timestamp_nanos()
                / 1_000_000,
        )
        .unwrap()
    };
    let now = millis("2028-02-29T01:30:11.017+09:00");
    let cutoff = millis("2027-03-01T01:30:11.017+09:00");
    assert_eq!(year_ago(now).unwrap(), cutoff);
    let (_temp, store) = setup().await;
    store.clock.millis.store(now, Ordering::Relaxed);
    store.write(Priority::Normal,move|tx,_|{
        tx.execute("INSERT INTO game_completion_stats_events VALUES ('a','user',format('%064x',0),?1-1),('b','user',format('%064x',0),?1)",[cutoff])?;
        Ok(())
    }).await.unwrap();
    assert_eq!(
        store.retain_statistics().await.unwrap(),
        Cleanup {
            deleted: 1,
            backlogged: 0
        }
    );
    assert_eq!(store.retain_statistics().await.unwrap(), Cleanup::default());
}

#[tokio::test]
async fn backlog_does_not_leave_participants_in_an_empty_summary() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    store.write(Priority::Normal,|tx,_|{
        tx.execute_batch("
                WITH RECURSIVE series(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM series WHERE n<10001)
                INSERT INTO game_sessions(session_id,chat_id,category,target,result,participant_count,question_count,hint_count,completed_at,created_at)
                SELECT 'game'||n,'r','FOOD','사과','CORRECT',2,1,0,1,1 FROM series;
                INSERT INTO game_logs(session_id,chat_id,user_id,sender,category,question_count,hint_count,wrong_guess_count,result,target,completed_at,created_at)
                SELECT session_id,chat_id,user,user,category,1,0,0,result,target,1,1 FROM game_sessions
                CROSS JOIN (SELECT 'a' user UNION ALL SELECT 'b');
            ")?;
        Ok(())
    }).await.unwrap();
    let initial = store.retain_statistics().await.unwrap();
    assert_eq!(initial.backlogged, 1);
    let summary = store
        .view(crate::store::api::Read::Summary)
        .await
        .unwrap()
        .unwrap();
    let crate::store::api::View::Summary(summary) = summary else {
        panic!()
    };
    assert_eq!(summary.games_played, 0);
    assert_eq!(summary.participants, 0);
    assert_eq!(
        store.retain_statistics().await.unwrap(),
        Cleanup {
            deleted: 2,
            backlogged: 0
        }
    );
}
