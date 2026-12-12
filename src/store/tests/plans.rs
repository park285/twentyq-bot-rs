use super::setup;
use crate::store::Error;
use sqlitedb::Priority;
use sqlitedb::rusqlite::{Connection, Params, params};

const REPLY: &str = include_str!("../queries/reply_due.sql");
const CLAIM: &str = include_str!("../queries/inbox_claim.sql");
const PENDING: &str = include_str!("../queries/pending_claim.sql");
const DUE: &str = include_str!("../queries/pending_due.sql");
const HISTORY: &str = include_str!("../queries/load_history.sql");
const RECENT: &str = include_str!("../queries/load_recent.sql");
const CAPACITY: &str = include_str!("../queries/pending_capacity.sql");

fn explain(db: &Connection, sql: &str, args: impl Params) -> Result<String, Error> {
    let mut query = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let rows = query
        .query_map(args, |r| r.get(3))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(rows.join("\n"))
}

fn expiration(db: &Connection) -> Result<(), Error> {
    for sql in [
        include_str!("../queries/expire/inbox_review.sql"),
        include_str!("../queries/expire/inbox_completed.sql"),
    ] {
        let plan = explain(db, sql, [2_000_000_000_000i64, 500])?;
        assert!(
            plan.contains("inbox_terminal") && !plan.contains("TEMP B-TREE"),
            "{plan}"
        );
    }
    let plan = explain(db, include_str!("../queries/backlog.sql"), [5000])?;
    for scan in [
        "SCAN iris_webhook_inbox",
        "SCAN iris_reply_outbox",
        "SCAN candidate",
        "SCAN o ",
    ] {
        assert!(!plan.contains(scan), "{plan}");
    }
    Ok(())
}

fn hot_paths(db: &Connection, phase: &str) -> Result<(), Error> {
    expiration(db)?;
    for cutoff in [0, 4_000, 9_000] {
        let reply = explain(db, REPLY, [cutoff])?;
        let inbox = explain(db, CLAIM, params![cutoff, "lease", cutoff + 15])?;
        let pending = explain(
            db,
            PENDING,
            params!["room-7", cutoff, "lease", cutoff + 15, "hash"],
        )?;
        let due = explain(db, DUE, params!["", cutoff, 32])?;
        let capacity = explain(db, CAPACITY, params!["room-7", "user-11"])?;
        let history = explain(db, HISTORY, params!["room-7", cutoff])?;
        let recent = explain(db, RECENT, params!["room-7", "category", "food", cutoff])?;
        println!(
            "{phase} {cutoff}\n{inbox}\n{reply}\n{pending}\n{due}\n{capacity}\n{history}\n{recent}"
        );
        for (plan, index) in [
            (&inbox, "inbox_due"),
            (&inbox, "inbox_head"),
            (&reply, "outbox_due"),
            (&reply, "INDEX"),
            (&pending, "pending_head"),
            (&due, "pending_head"),
            (&capacity, "pending_head"),
            (&history, "history_order"),
            (&recent, "topic_recent"),
        ] {
            assert!(plan.contains(index), "{index} not used in {plan}");
        }
        assert!(!reply.contains("SCAN prior"), "{reply}");
        for plan in [&reply, &inbox, &pending, &due, &capacity, &history, &recent] {
            assert!(
                !plan.contains("TEMP B-TREE") && !plan.contains("AUTOMATIC"),
                "{plan}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn active_fifo_and_history_queries_stay_indexed_after_backlog_changes() {
    let (_temp, store) = setup().await;
    store.write(Priority::Normal, |tx, _| {
        hot_paths(tx, "empty")?;
        tx.execute_batch("
            WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < 8000)
            INSERT INTO iris_webhook_inbox(scope,message_id,ordering_key,payload,status,available_at,created_at,updated_at,terminal_at)
            SELECT 'twentyq',format('sha256:%064x',i),format('sha256:%064x',i%128),'{}','completed',i,i,i,i FROM ids;
            WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < 8000)
            INSERT INTO game_pending_messages(game,chat_id,user_id,payload,enqueued_at,expires_at,claim_status,claim_attempts,terminal_at,terminal_reason)
            SELECT 'twentyq', 'room-' || (i%128),'user-' || i,'{}',i,i+300000,'dead',5,i,'exhausted' FROM ids;
            WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < 8000)
            INSERT INTO game_runtime_history(game,chat_id,item,expires_at,created_at)
            SELECT 'twentyq','room-' || (i%128),'{}',i,i FROM ids;
            WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < 2000)
            INSERT INTO game_runtime_topic_history(game,chat_id,scope,category,topic,expires_at,created_at)
            SELECT 'twentyq','room-' || (i%128),'category','food','item-' || i,i,i FROM ids;
            WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < 8000)
            INSERT INTO iris_reply_outbox(scope,message_id, phase, ordinal,room_id,client_request_id,payload,payload_hash,status,available_at,created_at,updated_at,expires_at)
            SELECT 'twentyq','msg-'||(i/2),'reply',i%2,'room', 'request-'||i, '{}', format('%064x',i),'accepted',i,i,i,i+300000 FROM ids;
            ANALYZE;
            UPDATE iris_reply_outbox SET status='pending' WHERE id>7500;
            UPDATE iris_webhook_inbox SET status='pending', terminal_at=NULL WHERE id>7500;
            UPDATE game_pending_messages SET claim_status='queued', terminal_at=NULL,terminal_reason=NULL,claim_attempts=0 WHERE id>7500;
        ")?;
        hot_paths(tx, "idle statistics")?;
        tx.execute_batch("ANALYZE")?;
        hot_paths(tx, "active statistics")
    }).await.unwrap();
}
