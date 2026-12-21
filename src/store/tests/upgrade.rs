use super::*;
use crate::scope::digest;
use crate::store::upgrade::old_id;

const OLD: &str = "roomthread:v1:cm9vbQ:MTAw";
const CURRENT: &str = "roomthread:v2:4:room:100";
const NOW: i64 = 4_102_444_800_000;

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

async fn confirm_seeded_thread(store: &Store) {
    store.db.migrate(MIGRATIONS).await.unwrap();
    store
        .write(Priority::High, |tx, _| {
            tx.execute(
                "INSERT INTO game_runtime_scope_owners VALUES(?1,'room','100')",
                [OLD],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

async fn prior_cutover(path: &Path, version: usize) -> Store {
    let store = previous(path).await;
    if version > 12 {
        store.db.migrate(&MIGRATIONS[..version]).await.unwrap();
        store
            .test_execute("UPDATE twentyq_state_origin SET binary_storage=1")
            .await;
    }
    if version >= 14 {
        store
            .test_execute("UPDATE twentyq_state_origin SET scope_keys_checked=1")
            .await;
    }
    store
}

async fn erased_game(path: &Path, version: usize, stored: &'static str, surviving: Option<bool>) {
    let store = prior_cutover(path, version).await;
    store.write(Priority::High,move |tx,_| {
        tx.execute(include_str!("../queries/save_round.sql"),params![stored,"{}",NOW,1])?;
        tx.execute("INSERT INTO game_runtime_players VALUES('twentyq',?1,'u','kept',?2,1,1)",params![stored,NOW])?;
        tx.execute(include_str!("../queries/admit.sql"),params![token("erased"),token(stored),"{}",1])?;
        tx.execute("UPDATE iris_webhook_inbox SET status='completed',terminal_at=2",[])?;
        tx.execute("INSERT INTO iris_reply_outbox(scope,message_id,phase,ordinal,room_id,client_request_id,payload_hash,status,available_at,created_at,updated_at,expires_at) VALUES ('twentyq','erased','reply',0,'','twentyq:v1:erased:reply:0',?1,'accepted',1,1,2,?2)",params![digest(b"erased"),NOW])?;
        if let Some(literal) = surviving {
            let mut raw = message("later","/스자 현황");
            if literal { raw["room"] = OLD.into(); } else { raw["threadId"] = "100".into(); }
            tx.execute(include_str!("../queries/admit.sql"),params![token("later"),token(stored),raw.to_string(),3])?;
        }
        Ok(())
    }).await.unwrap();
    store.close().await.unwrap();
}

#[tokio::test]
async fn surviving_traffic_does_not_prove_the_owner_of_a_game_or_its_players() {
    let sources = [
        (12, OLD),
        (13, CURRENT),
        (14, CURRENT),
        (14, "roomthread:v2:25:roomthread:v1:cm9vbQ:MTAw:"),
    ];
    let cases = sources
        .into_iter()
        .flat_map(|source| [None, Some(true), Some(false)].map(|evidence| (source, evidence)));
    for ((version, stored), surviving) in cases {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db/game.db");
        erased_game(&path, version, stored, surviving).await;
        assert!(matches!(Store::open(&path).await, Err(Error::Identity)));
        assert!(matches!(
            Store::inspect(&path).await,
            Err(Error::InvalidData)
        ));
        let db = Connection::open(&path).unwrap();
        let held:bool=db.query_one("SELECT (SELECT NOT scope_keys_checked FROM twentyq_state_origin) AND (SELECT chat_id=?1 FROM game_runtime_sessions) AND (SELECT chat_id=?1 FROM game_runtime_players) AND NOT EXISTS (SELECT 1 FROM iris_webhook_inbox WHERE ordering_key<>?2) AND (SELECT payload IS NULL AND room_id='' FROM iris_reply_outbox)",params![stored,token(stored)],|r|r.get(0)).unwrap();
        assert!(held);
        db.execute(
            "INSERT INTO game_runtime_scope_owners VALUES(?1,'other','100')",
            [stored],
        )
        .unwrap();
        drop(db);
        assert!(matches!(Store::open(&path).await, Err(Error::Identity)));
        let db = Connection::open(&path).unwrap();
        let literal = surviving == Some(false);
        let room = if literal { OLD } else { "room" };
        let thread = (!literal).then_some("100");
        db.execute(
            "UPDATE game_runtime_scope_owners SET room_id=?1,thread_id=?2",
            params![room, thread],
        )
        .unwrap();
        drop(db);
        let key = Scope::new(room, thread).unwrap().id();
        Store::open(&path).await.unwrap().close().await.unwrap();
        let reopened = Store::open(&path).await.unwrap();
        reopened.db.read(move |db| -> Result<(),Error> {
                assert!(db.query_one("SELECT (SELECT chat_id=?1 AND created_at=1 FROM game_runtime_sessions) AND (SELECT chat_id=?1 AND sender='kept' FROM game_runtime_players) AND (SELECT scope_keys_checked FROM twentyq_state_origin)",[key],|r|r.get::<_,bool>(0))?);
                Ok(())
            }).await.unwrap();
        reopened.close().await.unwrap();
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
    confirm_seeded_thread(&old).await;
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
                AND (SELECT legacy_receipts_through=1 AND scope_keys_checked FROM twentyq_state_origin)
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
    confirm_seeded_thread(&old).await;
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

const HELP: &str = r#"{"chatId":"room","type":"image","text":"","image":"/wAB"}"#;

fn old_help(tx: &Transaction<'_>, id: &str, body: &str, hash: &str) -> Result<(), Error> {
    tx.execute(
        include_str!("../queries/admit_reply.sql"),
        params![
            id,
            "reply",
            0,
            "room",
            format!("twentyq:v1:{id}:reply:0"),
            body,
            hash,
            1,
            NOW,
            1
        ],
    )?;
    Ok(())
}

#[tokio::test]
async fn inline_help_with_a_damaged_kind_or_hash_never_marks_a_partial_conversion_complete() {
    for (body, hash) in [
        (HELP.replacen("image", "imagx", 1), digest(HELP.as_bytes())),
        (HELP.to_owned(), digest(b"mismatch")),
        (HELP.replace("/wAB", ""), digest(HELP.as_bytes())),
        (
            r#"{"chatId":"room","type":"final","text":"notice","image":null}"#.to_owned(),
            digest(HELP.as_bytes()),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db/game.db");
        let old = previous(&path).await;
        let damaged = body.clone();
        old.write(Priority::High, move |tx, _| {
            old_help(tx, "first", HELP, &digest(HELP.as_bytes()))?;
            old_help(tx, "second", &damaged, &hash)?;
            tx.execute("UPDATE iris_reply_outbox SET status='outcome_unknown',attempts=2,first_attempt_at=1
                WHERE message_id='first'", [])?;
            Ok(())
        }).await.unwrap();
        old.close().await.unwrap();
        assert!(matches!(
            Store::inspect(&path).await,
            Err(Error::InvalidData)
        ));
        assert!(matches!(Store::open(&path).await, Err(Error::InvalidData)));
        {
            let db = Connection::open(&path).unwrap();
            assert!(db.query_one("SELECT (SELECT NOT binary_storage AND NOT scope_keys_checked FROM twentyq_state_origin)
                AND NOT EXISTS(SELECT 1 FROM game_reply_media)
                AND (SELECT payload=?1 AND status='outcome_unknown' AND attempts=2 AND first_attempt_at=1
                     FROM iris_reply_outbox WHERE message_id='first')
                AND (SELECT payload=?2 AND status='pending' AND attempts=0 AND first_attempt_at IS NULL
                     FROM iris_reply_outbox WHERE message_id='second')",
                params![HELP, body], |r|r.get::<_,bool>(0)).unwrap());
            db.execute(
                "UPDATE iris_reply_outbox SET payload=?1,payload_hash=?2 WHERE message_id='second'",
                params![HELP, digest(HELP.as_bytes())],
            )
            .unwrap();
        }
        assert_restored_help(&path).await;
    }
}

async fn assert_restored_help(path: &Path) {
    let store = Store::open(path).await.unwrap();
    store.check().await.unwrap();
    store.db.read(|db| -> Result<_, Error> {
        assert!(db.query_one("SELECT (SELECT count(*)=2 FROM game_reply_media WHERE data=x'FF0001')
            AND (SELECT binary_storage AND scope_keys_checked FROM twentyq_state_origin)
            AND (SELECT status='outcome_unknown' AND attempts=2 AND first_attempt_at=1
                 AND client_request_id='twentyq:v1:first:reply:0' FROM iris_reply_outbox WHERE message_id='first')",
            [], |r|r.get::<_,bool>(0))?);
        Ok(())
    }).await.unwrap();
    store.close().await.unwrap();
}

#[tokio::test]
async fn checked_databases_revisit_skipped_review_images_without_rewriting_scopes() {
    for version in [12, 13, 14, 15] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db/game.db");
        let old = prior_cutover(&path, version).await;
        old.write(Priority::High, |tx, _| {
            let changed = HELP.replacen("image", "imagx", 1);
            old_help(tx, "held", &changed, &digest(HELP.as_bytes()))?;
            tx.execute(
                "UPDATE iris_reply_outbox SET status='manual_review',terminal_reason='uncertain',
                attempts=3,first_attempt_at=1",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
        old.close().await.unwrap();
        assert!(matches!(Store::open(&path).await, Err(Error::InvalidData)));
        {
            let db = Connection::open(&path).unwrap();
            assert!(
                db.query_one(
                    "SELECT status='manual_review' AND terminal_reason='uncertain'
                AND attempts=3 AND first_attempt_at=1 AND payload ->> 'image'='/wAB'
                AND NOT EXISTS(SELECT 1 FROM game_reply_media) FROM iris_reply_outbox",
                    [],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap()
            );
            db.execute("UPDATE iris_reply_outbox SET payload=?1", [HELP])
                .unwrap();
        }
        Store::open(&path).await.unwrap().close().await.unwrap();
        let db = Connection::open(&path).unwrap();
        assert!(db.query_one("SELECT status='manual_review' AND terminal_reason='uncertain'
            AND attempts=3 AND first_attempt_at=1 AND json_type(payload,'$.image') IS NULL
            AND payload_hash=?1 AND data=x'FF0001' FROM iris_reply_outbox JOIN game_reply_media ON reply_id=id",
            [digest(HELP.as_bytes())], |r|r.get::<_,bool>(0)).unwrap());
    }
}

fn colliding_requests(tx: &Transaction<'_>, prior: &str) -> Result<(), Error> {
    for (id, room, thread) in [("thread", "room", Some("100")), ("literal", OLD, None)] {
        let mut raw = message(id, "/스자 현황");
        raw["room"] = room.into();
        if let Some(value) = thread {
            raw["threadId"] = value.into();
        }
        tx.execute(
            include_str!("../queries/admit.sql"),
            params![token(id), token(prior), raw.to_string(), 1],
        )?;
        let pending = json!({"roomId":room, "threadId":thread, "messageId":format!("queued-{id}"), "content":"/스자 현황", "isChainBatch":false});
        tx.query_one(
            include_str!("../queries/pending_insert.sql"),
            params![prior, id, pending.to_string(), 2, NOW + 20_000],
            |_| Ok(()),
        )?;
    }
    tx.execute("UPDATE game_pending_messages SET claim_status='claimed',claim_token='owner',claim_attempts=1,lease_until=?1,continuation_token='owner' WHERE user_id='literal'", [NOW+1])?;
    tx.execute(
        "INSERT INTO scope_leases VALUES(?1,'owner',?2)",
        params![token(prior), NOW + 1],
    )?;
    Ok(())
}

fn check_turn(claim: &Claim, key: &str, message: &str) {
    let Incoming::Command(turn) = claim.decode("/스자").unwrap() else {
        panic!()
    };
    assert_eq!(turn.message_id, message);
    assert_eq!(turn.scope.id(), key);
}

async fn check_queued_turn(store: &Store, key: &str, id: &str) {
    let pending = store
        .claim_pending(key, Duration::from_secs(1))
        .await
        .unwrap()
        .unwrap();
    check_turn(&pending, key, id);
    assert_eq!(pending.attempts(), 1);
}

async fn check_lease_blocks_only_its_room(store: &Store, room: &str, duration: Duration) -> Claim {
    let first = store.claim_inbox(duration).await.unwrap().unwrap();
    check_turn(&first, CURRENT, "thread");
    assert!(store.claim_inbox(duration).await.unwrap().is_none());
    assert!(store.claim_pending(room, duration).await.unwrap().is_none());
    first
}

async fn assert_split_requests(store: &Store) {
    let set_time = |now| {
        store
            .clock
            .millis
            .store(now, std::sync::atomic::Ordering::Relaxed);
    };
    set_time(NOW);
    let duration = Duration::from_secs(1);
    let literal = Scope::new(OLD, None).unwrap().id();
    let first = check_lease_blocks_only_its_room(store, &literal, duration).await;
    set_time(NOW + 2);
    let second = store.claim_inbox(duration).await.unwrap().unwrap();
    check_turn(&second, &literal, "literal");
    store.ignore(first, None).await.unwrap();
    store.ignore(second, None).await.unwrap();
    check_queued_turn(store, CURRENT, "queued-thread").await;
    check_queued_turn(store, &literal, "queued-literal").await;
}

#[tokio::test]
async fn colliding_room_and_thread_keep_independent_queues_and_the_owners_lease() {
    for prior in [OLD, CURRENT] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db/game.db");
        let old = previous(&path).await;
        if prior == CURRENT {
            old.db.migrate(&MIGRATIONS[..13]).await.unwrap();
            old.test_execute("UPDATE twentyq_state_origin SET binary_storage=1")
                .await;
        }
        old.write(Priority::High, move |tx, _| colliding_requests(tx, prior))
            .await
            .unwrap();
        old.close().await.unwrap();
        Store::open(&path).await.unwrap().close().await.unwrap();
        let store = Store::open(&path).await.unwrap();
        assert_split_requests(&store).await;
        store.close().await.unwrap();
    }
}

#[tokio::test]
async fn quarantined_requests_keep_their_evidence_and_cannot_redirect_live_leases() {
    for (version, prior) in [(12, OLD), (13, CURRENT), (14, CURRENT)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db/game.db");
        let old = prior_cutover(&path, version).await;
        let mut event = message("queued-thread", "/스자 현황");
        event["room"] = "damaged\troom".into();
        let original = event.to_string();
        let pending = r#"{"roomId":false,"messageId":"queued-thread"}"#;
        old.write(Priority::High, move |tx, _| {
            colliding_requests(tx, prior)?;
            tx.execute("INSERT INTO game_pending_messages(game,chat_id,user_id,payload,enqueued_at,expires_at,
                claim_status,claim_attempts,terminal_at,terminal_reason,model_started)
                VALUES('twentyq',?1,'held',?2,1,?3,'dead',3,4,'inconsistent_identity',1)",
                params![prior, pending, NOW])?;
            tx.execute(include_str!("../queries/admit.sql"),
                params![token("queued-thread"), token(prior), event.to_string(), 1])?;
            tx.execute("UPDATE iris_webhook_inbox SET status='manual_review',terminal_at=5,
                terminal_reason='inconsistent_identity',model_started=1,attempts=2 WHERE message_id=?1",
                [token("queued-thread")])?;
            Ok(())
        }).await.unwrap();
        old.close().await.unwrap();
        Store::open(&path).await.unwrap().close().await.unwrap();
        let store = Store::open(&path).await.unwrap();
        store.db.read(move |db| -> Result<_, Error> {
            assert!(db.query_one("SELECT
                (SELECT chat_id=?1 AND payload=?2 AND terminal_reason='inconsistent_identity' AND terminal_at=4
                   AND claim_attempts=3 AND model_started=1 AND claim_token IS NULL AND lease_until IS NULL
                   FROM game_pending_messages WHERE claim_status='dead')
                AND (SELECT ordering_key=?3 AND payload=?4 AND terminal_reason='inconsistent_identity' AND terminal_at=5
                   AND attempts=2 AND model_started=1 AND claim_token IS NULL AND lease_until IS NULL
                   FROM iris_webhook_inbox WHERE status='manual_review')
                AND (SELECT token='owner' AND expires_at=?5 FROM scope_leases)",
                params![prior, pending, token(prior), original, NOW+1], |r|r.get::<_,bool>(0))?);
            Ok(())
        }).await.unwrap();
        assert_split_requests(&store).await;
        store.close().await.unwrap();
    }
}

#[tokio::test]
async fn an_active_malformed_owner_still_blocks_conversion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db/game.db");
    let old = previous(&path).await;
    old.write(Priority::High, |tx, _| {
        colliding_requests(tx, OLD)?;
        tx.execute(
            "UPDATE game_pending_messages SET payload=json_set(payload,'$.roomId',42),
            model_started=1 WHERE claim_status='claimed'",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    old.close().await.unwrap();
    assert!(matches!(Store::open(&path).await, Err(Error::InvalidData)));
    let db = Connection::open(path).unwrap();
    assert!(db.query_one("SELECT (SELECT NOT binary_storage AND NOT scope_keys_checked FROM twentyq_state_origin)
        AND (SELECT chat_id=?1 AND model_started=1 AND claim_token='owner' AND lease_until=?2 AND claim_attempts=1
             FROM game_pending_messages WHERE claim_status='claimed')
        AND (SELECT ordering_key=?3 AND token='owner' FROM scope_leases)",
        params![OLD, NOW+1, token(OLD)], |r|r.get::<_,bool>(0)).unwrap());
}

#[tokio::test]
async fn only_unexpired_game_state_requires_an_owner_and_cleanup_rolls_back_with_conversion() {
    for (version, prior) in [(12, OLD), (13, CURRENT), (14, CURRENT)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db/game.db");
        let old = prior_cutover(&path, version).await;
        old.write(Priority::High, move |tx, _| {
            tx.execute(include_str!("../queries/save_round.sql"), params![prior,"{}",1,1])?;
            tx.execute("WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<501)
                INSERT INTO game_runtime_topic_history(game,chat_id,scope,category,topic,expires_at,created_at)
                SELECT 'twentyq',?1,'global','','old',1,n FROM seq", [prior])?;
            tx.execute("INSERT INTO game_rate_limits VALUES('twentyq',?1,'u','question',?2)", params![prior, i64::MAX])?;
            tx.execute("INSERT INTO game_runtime_players VALUES('twentyq','other','u','kept',?1,1,1)", [i64::MAX])?;
            Ok(())
        }).await.unwrap();
        old.close().await.unwrap();
        assert!(matches!(Store::open(&path).await, Err(Error::Identity)));
        {
            let db = Connection::open(&path).unwrap();
            assert!(
                db.query_one(
                    "SELECT (SELECT count(*)=501 FROM game_runtime_topic_history)
                AND (SELECT chat_id=?1 FROM game_runtime_sessions)
                AND (SELECT NOT scope_keys_checked FROM twentyq_state_origin)",
                    [prior],
                    |row| row.get::<_, bool>(0)
                )
                .unwrap()
            );
            db.execute("UPDATE game_rate_limits SET expires_at=1", [])
                .unwrap();
        }
        let store = Store::open(&path).await.unwrap();
        store
            .db
            .read(|db| -> Result<_, Error> {
                assert!(db.query_one(
                    "SELECT NOT EXISTS(SELECT 1 FROM game_runtime_scope_owners)
                AND NOT EXISTS(SELECT 1 FROM game_runtime_sessions)
                AND NOT EXISTS(SELECT 1 FROM game_runtime_topic_history)
                AND NOT EXISTS(SELECT 1 FROM game_rate_limits)
                AND (SELECT sender='kept' FROM game_runtime_players WHERE chat_id='other')
                AND (SELECT scope_keys_checked FROM twentyq_state_origin)",
                    [],
                    |row| row.get::<_, bool>(0)
                )?);
                Ok(())
            })
            .await
            .unwrap();
        store.close().await.unwrap();
    }
}

#[tokio::test]
async fn stored_control_characters_cannot_alias_a_valid_session_during_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db/game.db");
    let bad = "roomthread:v2:2:42:1\t2";
    erased_game(&path, 14, bad, None).await;
    assert!(matches!(Store::open(&path).await, Err(Error::Identity)));
    let db = Connection::open(&path).unwrap();
    assert_eq!(
        db.query_one("SELECT chat_id FROM game_runtime_sessions", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        bad
    );
}

#[tokio::test]
async fn ambiguous_game_ownership_rolls_back_without_selecting_the_first_room() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db/game.db");
    let old = previous(&path).await;
    old.write(Priority::High, |tx, _| {
        colliding_requests(tx, OLD)?;
        tx.execute(
            include_str!("../queries/save_round.sql"),
            params![OLD, "{}", NOW, 1],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    old.close().await.unwrap();
    assert!(matches!(Store::open(&path).await, Err(Error::Identity)));
    let db = Connection::open(&path).unwrap();
    let intact:bool=db.query_one("SELECT (SELECT NOT scope_keys_checked AND NOT binary_storage FROM twentyq_state_origin)
        AND (SELECT chat_id=?1 FROM game_runtime_sessions)
        AND (SELECT count(*)=2 FROM game_pending_messages WHERE chat_id=?1)
        AND (SELECT count(*)=2 FROM iris_webhook_inbox WHERE ordering_key=?2)
        AND (SELECT ordering_key=?2 AND token='owner' FROM scope_leases)",params![OLD,token(OLD)],|r|r.get(0)).unwrap();
    assert!(intact);
}

#[tokio::test]
async fn overlapping_old_and_new_primary_keys_move_together_without_losing_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db/game.db");
    let old = previous(&path).await;
    old.write(Priority::High, |tx,_| {
        seed_scope(tx)?;
        tx.execute(include_str!("../queries/save_round.sql"),params![CURRENT,"{}",NOW,2])?;
        tx.execute("INSERT INTO game_rate_limits VALUES ('twentyq',?1,'u','question',?2)", params![CURRENT,NOW+1])?;
        tx.execute("INSERT INTO scope_leases VALUES (?1,'other',?2)",params![token(CURRENT),NOW+1])?;
        tx.execute("UPDATE game_pending_messages SET claim_status='queued',claim_token=NULL,claim_attempts=0,lease_until=NULL,continuation_token=NULL",[])?;
        let raw=json!({"roomId":CURRENT,"content":"/스자 현황","messageId":"other","isChainBatch":false});
        tx.query_one(include_str!("../queries/pending_insert.sql"),params![CURRENT,"user",raw.to_string(),2,NOW],|_|Ok(()))?;
        Ok(())
    }).await.unwrap();
    confirm_seeded_thread(&old).await;
    old.close().await.unwrap();
    let store = Store::open(&path).await.unwrap();
    store.db.read(|db| -> Result<(), Error> {
        let wrapped=Scope::new(CURRENT,None).unwrap().id();
        for (key, counter, owner) in [(CURRENT, 1_i64,"lease"),(wrapped.as_str(),2,"other")] {
            let ok:bool=db.query_one("SELECT (SELECT created_at=?2 FROM game_runtime_sessions WHERE chat_id=?1)
                AND (SELECT expires_at=?3 FROM game_rate_limits WHERE chat_id=?1)
                AND (SELECT enqueued_at=?2 FROM game_pending_messages WHERE chat_id=?1 AND user_id='user')
                AND (SELECT token=?4 AND expires_at=?3 FROM scope_leases WHERE ordering_key=?5)",params![key,counter,NOW+counter-1,owner,token(key)],|r|r.get(0))?;
            assert!(ok);
        }
        Ok(())
    }).await.unwrap();
    store.close().await.unwrap();
}

#[tokio::test]
async fn new_games_skip_old_receipts_and_retention_does_not_extend_the_cutover() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db/game.db");
    let old = previous(&path).await;
    old.write(Priority::High, |tx, _| seed_scope(tx))
        .await
        .unwrap();
    confirm_seeded_thread(&old).await;
    old.close().await.unwrap();
    let store = Store::open(&path).await.unwrap();
    store
        .clock
        .millis
        .store(NOW, std::sync::atomic::Ordering::Relaxed);
    store
        .write(Priority::Normal, |tx, _| {
            let applies = |start: i64| {
                tx.query_one(
                    include_str!("../queries/legacy_receipts.sql"),
                    [start],
                    |r| r.get::<_, bool>(0),
                )
            };
            assert!(applies(1)?);
            assert!(!applies(2)?);
            tx.execute(
                "INSERT INTO game_completion_stats_events VALUES('current','user',?1,?2)",
                params![digest(b"current"), NOW],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(store.retain_statistics().await.unwrap().deleted, 1);
    store.db.read(|db| -> Result<(), Error> {
        let ok:bool=db.query_one("SELECT legacy_receipts_through IS NULL AND EXISTS (SELECT 1 FROM game_completion_stats_events WHERE session_id='current') FROM twentyq_state_origin",[],|r|r.get(0))?;
        assert!(ok);
        Ok(())
    }).await.unwrap();
    store.close().await.unwrap();
}
