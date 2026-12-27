use super::setup;
use crate::store::Error;
use crate::store::delivery::{DUE as REPLY, EXPIRING, FOLLOWING, PREDECESSOR, RECHECK};
use sqlitedb::Priority;
use sqlitedb::rusqlite::{Connection, Params, params};

const HEADS: &str = include_str!("../queries/inbox_heads.sql");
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

fn game_reads(db: &Connection) -> Result<(), Error> {
    let origin = explain(
        db,
        include_str!("../queries/chain_received_at.sql"),
        params!["message", "thread", 5000],
    )?;
    assert!(
        origin.contains("SEARCH iris_webhook_inbox") && origin.contains("message_id=?"),
        "{origin}"
    );
    let wrong = explain(
        db,
        include_str!("../queries/load_wrong.sql"),
        params!["room-7", 4000],
    )?;
    assert!(
        wrong.contains("wrong_guesses_by_scope") && !wrong.contains("TEMP B-TREE"),
        "{wrong}"
    );
    Ok(())
}

fn waiting_plan(db: &Connection, phase: &str) -> Result<(), Error> {
    let identity = explain(
        db,
        include_str!("../queries/find_reply.sql"),
        params!["resume", "waiting", 0],
    )?;
    println!("{phase} waiting\n{identity}");
    assert!(
        identity.contains("SEARCH o USING INDEX")
            && identity.contains("SEARCH admission USING INTEGER PRIMARY KEY")
            && !identity.contains("SCAN "),
        "{identity}"
    );
    let record = explain(db, include_str!("../queries/waiting_admission.sql"), [112])?;
    assert!(record.contains("USING INTEGER PRIMARY KEY"), "{record}");
    let inbox = explain(
        db,
        include_str!("../queries/legacy_waiting_inbox.sql"),
        ["sha256:token"],
    )?;
    let queue = explain(
        db,
        include_str!("../queries/legacy_waiting_queue.sql"),
        ["room-7", "resume"],
    )?;
    for plan in [inbox, queue] {
        assert!(
            plan.contains("SEARCH ") && !plan.contains("SCAN "),
            "{plan}"
        );
    }
    Ok(())
}

fn expiry_plans(db: &Connection, phase: &str, cutoff: i64) -> Result<(), Error> {
    let bounds = [cutoff, cutoff + 45, cutoff - 10, 8, 50];
    let expiring = explain(db, EXPIRING, bounds)?;
    let predecessor = explain(db, PREDECESSOR, [cutoff, cutoff, 50, 8, 45, 75])?;
    assert!(
        predecessor.contains("SEARCH o USING INDEX outbox_due")
            && !predecessor.contains("TEMP B-TREE"),
        "{predecessor}"
    );
    let recheck = explain(
        db,
        RECHECK,
        [cutoff, cutoff + 45, cutoff - 10, 8, 50, cutoff, cutoff],
    )?;
    let following = explain(db, FOLLOWING, bounds)?;
    println!("{phase} expiry\n{expiring}\n{predecessor}\n{recheck}\n{following}");
    assert!(
        expiring.contains("outbox_due") && !expiring.contains("TEMP B-TREE"),
        "{expiring}"
    );
    assert!(
        recheck.contains("SEARCH o USING INTEGER PRIMARY KEY"),
        "{recheck}"
    );
    assert!(
        following.contains("SEARCH sibling USING")
            && following.contains("SEARCH o USING INTEGER PRIMARY KEY")
            && !following.contains("outbox_due"),
        "{following}"
    );
    Ok(())
}

fn hot_paths(db: &Connection, phase: &str) -> Result<(), Error> {
    expiration(db)?;
    game_reads(db)?;
    waiting_plan(db, phase)?;
    let residual = explain(
        db,
        include_str!("../queries/residual_reply_image.sql"),
        [i64::MIN],
    )?;
    assert!(
        residual.contains("reply_legacy_image") && !residual.contains("TEMP B-TREE"),
        "{residual}"
    );
    for cutoff in [0, 4_000, 9_000] {
        let reply = explain(db, REPLY, params![cutoff, None::<i64>, 0, 0])?;
        expiry_plans(db, phase, cutoff)?;
        let inbox = explain(db, HEADS, [cutoff, 16])?;
        let pending = explain(
            db,
            PENDING,
            params!["room-7", cutoff, "lease", cutoff + 15, "hash"],
        )?;
        let due = explain(db, DUE, params!["", cutoff])?;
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
            INSERT INTO game_waiting_admission(reply_id,binding,chunks)
            SELECT id, payload_hash, 1 FROM iris_reply_outbox WHERE id % 2 = 0;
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

#[tokio::test]
async fn all_due_inbox_heads_keep_their_order_without_a_full_sort() {
    let (_temp, store) = setup().await;
    store.write(Priority::Normal, |tx, _| {
        tx.execute_batch("
            WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < 10016)
            INSERT INTO iris_webhook_inbox(scope,message_id,ordering_key,payload,status,available_at,created_at,updated_at)
            SELECT 'twentyq',format('sha256:%064x',i),format('sha256:%064x',i),'{}','pending',i/2,i,i FROM ids;
            INSERT INTO scope_leases VALUES(format('sha256:%064x',0),'locked',200000);
            ANALYZE;
        ")?;
        let plan = explain(tx, HEADS, [100_000, 16])?;
        assert!(plan.contains("inbox_due") && !plan.contains("TEMP B-TREE"), "{plan}");
        Ok(())
    }).await.unwrap();
}

fn synonym_lookups(db: &Connection) -> Result<(), Error> {
    for sql in [
        include_str!("../queries/load_aliases.sql"),
        include_str!("../queries/synonym_canonical.sql"),
    ] {
        let plan = explain(db, sql, ["단일"])?;
        assert!(
            plan.contains("synonym_canonical_keys") && !plan.contains("TEMP B-TREE"),
            "{plan}"
        );
    }
    let pending = explain(db, include_str!("../queries/synonym_unindexed.sql"), [256])?;
    assert!(
        pending.contains("synonym_canonical_keys")
            && pending.contains("alias=?")
            && !pending.contains("TEMP B-TREE"),
        "{pending}"
    );
    let target = explain(db, include_str!("../queries/synonym_target.sql"), ["단일"])?;
    assert!(target.contains("synonym_alias_keys"), "{target}");
    let conflict = explain(
        db,
        include_str!("../queries/synonym_conflict.sql"),
        ["단일", "별칭"],
    )?;
    assert!(
        conflict.contains("synonym_canonical_keys") && conflict.contains("synonym_alias_keys"),
        "{conflict}"
    );
    Ok(())
}

#[tokio::test]
async fn skewed_dictionary_still_uses_indexes_for_selective_lookups() {
    let (_temp, store) = setup().await;
    store
        .write(Priority::Normal, |tx, _| {
            synonym_lookups(tx)?;
            tx.execute_batch(
                "
            WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<8192)
            INSERT INTO game_synonyms SELECT 'twentyq','a'||i,'공통',i FROM ids;
            INSERT INTO game_synonyms VALUES('twentyq','별칭','단일',1);
            ANALYZE;",
            )?;
            synonym_lookups(tx)?;
            tx.execute_batch(
                "
            UPDATE twentyq_synonym_keys SET alias_key=alias,
                canonical_key=CASE WHEN alias='별칭' THEN '단일' ELSE '공통' END;
            ANALYZE;",
            )?;
            synonym_lookups(tx)
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn room_activity_starts_at_the_session_window_and_looks_up_each_log() {
    let (_temp, store) = setup().await;
    store.write(Priority::Normal, |tx,_| {
        tx.execute_batch("
            WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<2048)
            INSERT INTO game_sessions SELECT i,'s'||i,'room-'||(i%32),'food','item','CORRECT',1,0,0,i,i FROM ids;
            INSERT INTO game_logs SELECT id,chat_id,'u'||id,'name',category,0,0,0,result,target,completed_at,created_at,session_id FROM game_sessions;
            ANALYZE;")?;
        let plan=explain(tx,include_str!("../queries/room_activity.sql"),params!["room-7", 100, 1100])?;
        for search in ["sessions_room_stats", "completed_at>?", "SEARCH l ", "session_id=?", "SEARCH n "] {
            assert!(plan.contains(search),"{plan}");
        }
        assert!(!plan.contains("AUTOMATIC"),"{plan}");
        Ok(())
    }).await.unwrap();
}

fn failure_paths(db: &Connection, cutoff: i64) -> Result<(), Error> {
    let remove_failures = explain(
        db,
        include_str!("../queries/expire/game_replay_failures.sql"),
        [cutoff, 500],
    )?;
    let failures = explain(db, include_str!("../queries/export_failures.sql"), [cutoff])?;
    for plan in [&remove_failures, &failures] {
        assert!(
            plan.contains("replay_failure_expiration")
                && !plan.contains("TEMP B-TREE")
                && !plan.contains("SCAN game_replay_failures"),
            "{plan}"
        );
    }
    println!("{cutoff}\n{remove_failures}\n{failures}");
    Ok(())
}

fn replay_paths(db: &Connection) -> Result<(), Error> {
    let players = explain(db, include_str!("../queries/export_players.sql"), ["s42"])?;
    assert!(
        players.contains("SEARCH l ")
            && players.contains("session_id=?")
            && !players.contains("TEMP B-TREE"),
        "{players}"
    );
    let delete = explain(
        db,
        include_str!("../queries/expire/game_sessions.sql"),
        [1024, 500],
    )?;
    assert!(
        delete.contains("sessions_completed")
            && delete.contains("game_replay_transcripts")
            && !delete.contains("SCAN game_replay_transcripts"),
        "{delete}"
    );
    for cutoff in [1, 1024, 2047] {
        let expire = explain(
            db,
            include_str!("../queries/expire/game_replay_transcripts.sql"),
            [cutoff, 500],
        )?;
        assert!(
            expire.contains("replay_expiration") && !expire.contains("TEMP B-TREE"),
            "{expire}"
        );
        let export = explain(db, include_str!("../queries/export_replays.sql"), [cutoff])?;
        assert!(
            export.contains("session_id=?")
                && export.contains("replay_expiration")
                && !export.contains("TEMP B-TREE"),
            "{export}"
        );
        failure_paths(db, cutoff)?;
        println!("{cutoff}\n{expire}\n{export}\n{players}\n{delete}");
    }
    Ok(())
}

#[tokio::test]
async fn replay_expiration_and_player_reads_use_indexes() {
    let (_temp, store) = setup().await;
    store.write(Priority::Normal, |tx,_| {
        replay_paths(tx)?;
        tx.execute_batch("
            WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<2048)
            INSERT INTO game_sessions SELECT i,'s'||i,'room-'||(i%32),'food','item','CORRECT',1,0,0,i,i FROM ids;
            INSERT INTO game_logs SELECT id,chat_id,'u'||id,'name',category,0,0,0,result,target,completed_at,created_at,session_id FROM game_sessions;
            INSERT INTO game_replay_transcripts SELECT session_id,'{}',id FROM game_sessions;
            INSERT INTO game_replay_failures SELECT id,'{}',id FROM game_sessions;
            ANALYZE;")?;
        replay_paths(tx)
    }).await.unwrap();
}
