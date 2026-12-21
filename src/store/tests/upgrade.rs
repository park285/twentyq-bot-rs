use super::*;
use crate::scope::digest;
use crate::store::upgrade::old_id;

const OLD: &str = "roomthread:v1:cm9vbQ:MTAw";
const CURRENT: &str = "roomthread:v2:4:room:100";
const NOW: i64 = 1_800_000_000_000;

pub(super) async fn previous(path: &Path) -> Store {
    let store = Store::connect(path).await.unwrap();
    store.db.migrate(&MIGRATIONS[..12]).await.unwrap();
    store
        .test_execute("INSERT INTO twentyq_state_origin VALUES(1,'fresh',NULL,1)")
        .await;
    store
}

#[test]
fn scope_keys_are_unambiguous_for_unicode_delimiters_and_reserved_room_names() {
    for (room, thread) in [
        ("방:1", Some("1001")),
        ("a:b", Some("c")),
        ("a", Some("b:c")),
        ("roomthread:v2:1:a:b", None),
    ] {
        let scope = Scope::new(room, thread).unwrap();
        let key = scope.id();
        let restored = Scope::from_pending(&key, "", None).unwrap();
        assert_eq!(restored.room(), room);
        assert_eq!(restored.thread(), thread);
        assert_eq!(Scope::room_id(&key), room);
    }
    assert_ne!(
        statistics::player_id("a:b", "c"),
        statistics::player_id("a", "b:c")
    );
    for broken in [
        OLD,
        "roomthread:v2:1:방:1",
        "roomthread:v2:01:a:b",
        "roomthread:v2:2:a:b",
        "roomthread:v2:1:a:",
    ] {
        assert!(Scope::from_pending(broken, "", None).is_none());
    }
}

fn seed_scope(tx: &Transaction<'_>) -> Result<(), Error> {
    let old_key = token(OLD);
    tx.execute(
        "INSERT INTO game_runtime_sessions VALUES ('twentyq',?1,'{}',?2,1,1)",
        params![OLD, NOW],
    )?;
    tx.execute(
        "INSERT INTO game_rate_limits VALUES ('twentyq',?1,'u','question',?2)",
        params![OLD, NOW],
    )?;
    tx.execute("INSERT INTO game_pending_messages(game,chat_id,user_id,payload,enqueued_at,expires_at,claim_status,claim_token,lease_until,claim_attempts,continuation_token) VALUES ('twentyq',?1,'user',?2,1,?3,'claimed','lease',?3,1,'continuation')", params![OLD, json!({"roomId":"room","threadId":"100","content":"question","messageId":"chain","isChainBatch":false}).to_string(), NOW])?;
    tx.execute(
        "INSERT INTO scope_leases VALUES (?1,'lease',?2)",
        params![old_key, NOW],
    )?;
    tx.execute(
        include_str!("../queries/admit.sql"),
        params![token("chain"), old_key, "{}", 1],
    )?;
    tx.execute(
        "UPDATE iris_webhook_inbox SET status='completed', terminal_at=2",
        [],
    )?;
    let event = message("start", "/custom 시작");
    let raw = event.to_string().replace("\"100\"", "\"201\"");
    let only_inbox = Scope::new("room", Some("201")).unwrap();
    tx.execute(
        include_str!("../queries/admit.sql"),
        params![token("start"), token(&old_id(&only_inbox)), raw, 3],
    )?;
    tx.execute("INSERT INTO user_stats (id,chat_id,user_id,total_games_started,created_at,updated_at) VALUES ('unrelated','방:1','user:1',3,1,2)", [])?;
    tx.execute(
        "INSERT INTO game_completion_stats_events VALUES('kept-id','user',?1,1)",
        [digest(b"receipt")],
    )?;
    Ok(())
}

#[tokio::test]
async fn upgrade_rekeys_inbox_and_pending_leases_without_touching_identity_or_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db/game.db");
    let old = previous(&path).await;
    old.write(Priority::High, |tx, _| seed_scope(tx))
        .await
        .unwrap();
    old.close().await.unwrap();
    for _ in 0..2 {
        let store = Store::open(&path).await.unwrap();
        store.db.read(|db| -> Result<_, Error> {
            let retained: bool = db.query_one("SELECT
                (SELECT chat_id FROM game_runtime_sessions)=?1 AND (SELECT chat_id FROM game_rate_limits)=?1
                AND (SELECT chat_id=?1 AND claim_token='lease' AND continuation_token='continuation' AND lease_until=?2 FROM game_pending_messages)
                AND (SELECT ordering_key=?3 AND token='lease' AND expires_at=?2 FROM scope_leases)
                AND (SELECT ordering_key=?3 AND message_id=?4 AND payload='{}' FROM iris_webhook_inbox WHERE status='completed')
                AND (SELECT ordering_key=?5 AND payload ->> 'text'='/custom 시작' FROM iris_webhook_inbox WHERE status='pending')
                AND (SELECT id=?6 AND total_games_started=3 FROM user_stats)
                AND (SELECT legacy_receipts FROM twentyq_state_origin)
                AND (SELECT payload_hash=?7 FROM game_completion_stats_events WHERE session_id='kept-id')",
                params![CURRENT, NOW, token(CURRENT), token("chain"), token("roomthread:v2:4:room:201"), statistics::player_id("방:1", "user:1"), digest(b"receipt")], |r| r.get(0))?;
            assert!(retained);
            Ok(())
        }).await.unwrap();
        store.close().await.unwrap();
    }
}

async fn seed_invalid_image(path: &Path) {
    let old = previous(path).await;
    old.write(Priority::High, |tx, _| {
        seed_scope(tx)?;
        let raw = r#"{"chatId":"room","type":"image","text":"","image":"bad!"}"#;
        tx.execute(
            include_str!("../queries/admit_reply.sql"),
            params![
                "broken",
                "reply",
                0,
                "room",
                "twentyq:v1:broken:reply:0",
                raw,
                digest(raw.as_bytes()),
                1,
                NOW,
                1
            ],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    old.close().await.unwrap();
}

#[tokio::test]
async fn invalid_legacy_bytes_rollback_keys_and_images_and_leave_the_upgrade_resumable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db/game.db");
    seed_invalid_image(&path).await;
    assert!(Store::open(&path).await.is_err());
    let db = Connection::open(&path).unwrap();
    let unchanged: bool = db.query_one("SELECT (SELECT binary_storage=0 FROM twentyq_state_origin) AND (SELECT chat_id=?1 FROM game_pending_messages) AND NOT EXISTS(SELECT 1 FROM game_reply_media) AND (SELECT payload ->> 'image'='bad!' FROM iris_reply_outbox)", [OLD], |r|r.get(0)).unwrap();
    assert!(unchanged);
    let fixed = r#"{"chatId":"room","type":"image","text":"","image":"/wAB"}"#;
    db.execute(
        "UPDATE iris_reply_outbox SET payload=?1,payload_hash=?2",
        params![fixed, digest(fixed.as_bytes())],
    )
    .unwrap();
    drop(db);
    let migrated = Store::open(&path).await.unwrap();
    migrated
        .db
        .read(|db| -> Result<_, Error> {
            assert_eq!(
                db.query_one("SELECT data FROM game_reply_media", [], |row| row
                    .get::<_, Vec<u8>>(0))?,
                [255, 0, 1]
            );
            assert_eq!(
                db.query_one("SELECT chat_id FROM game_pending_messages", [], |row| {
                    row.get::<_, String>(0)
                })?,
                CURRENT
            );
            Ok(())
        })
        .await
        .unwrap();
    migrated.close().await.unwrap();
}
