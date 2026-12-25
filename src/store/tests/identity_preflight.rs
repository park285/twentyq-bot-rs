use super::*;

const PREFLIGHT: &str = include_str!("../../../scripts/identity-preflight.sql");

fn report(path: &Path, cutover: i64) -> Vec<(String, String, i64)> {
    let db = read_only(path, false).unwrap();
    let mut query = db.prepare(PREFLIGHT).unwrap();
    assert!(query.readonly());
    query
        .query_map([cutover], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[tokio::test]
async fn every_unexpired_runtime_table_can_require_an_owner_without_a_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state/game.db");
    let store = upgrade::previous(&path).await;
    store.test_execute(
        "INSERT INTO game_runtime_sessions VALUES ('twentyq','roomthread:v1:a','{}',101,1,1);
         INSERT INTO game_runtime_categories VALUES ('twentyq','roomthread:v1:b','c',101,1);
         INSERT INTO game_runtime_hint_counts VALUES ('twentyq','roomthread:v1:c',0,101,1);
         INSERT INTO game_runtime_history VALUES (1,'twentyq','roomthread:v1:d','{}',101,1);
         INSERT INTO game_runtime_players VALUES ('twentyq','roomthread:v1:e','u','n',101,1,1);
         INSERT INTO game_runtime_players VALUES ('twentyq','roomthread:v1:e','u2','n',101,1,1);
         INSERT INTO game_runtime_wrong_guesses VALUES ('twentyq','roomthread:v1:f','u','g',101,1);
         INSERT INTO game_runtime_surrender_votes VALUES ('twentyq','roomthread:v1:g','{}',101,1);
         INSERT INTO game_runtime_judge_consensus VALUES (1,'twentyq','roomthread:v1:h','u','t','g','r','','{}','{}',101,1);
         INSERT INTO game_runtime_topic_history VALUES (1,'twentyq','roomthread:v1:i','s','c','t',101,1);
         INSERT INTO game_rate_limits VALUES ('twentyq','roomthread:v1:j','u','q',102);
         INSERT INTO game_runtime_sessions VALUES ('twentyq','roomthread:v1:j','{}',100,1,1);
         INSERT INTO game_runtime_sessions VALUES ('twentyq','ordinary','{}',110,1,1)",
    ).await;
    store.close().await.unwrap();
    for (time, keys) in [(100, 10), (101, 1)] {
        assert_eq!(
            report(&path, time),
            [("stop".into(), "runtime_owner_required".into(), keys)]
        );
    }
    assert!(report(&path, 102).is_empty());
}

#[tokio::test]
async fn utf8_lengths_separate_delimiters_and_detect_keys_reassigned_to_other_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state/game.db");
    let store = upgrade::previous(&path).await;
    store
        .write(Priority::High, |tx, _| {
            tx.execute(
                "INSERT INTO user_stats(id,chat_id,user_id,created_at,updated_at) VALUES
                 ('first','방:1','u:1',1,1), (?1,'방','1:u:1',1,1)",
                [statistics::player_id("방:1", "u:1")],
            )?;
            let wrapped = Scope::new("roomthread:방", None).unwrap().id();
            tx.execute(
                "INSERT INTO game_runtime_sessions VALUES
                 ('twentyq','roomthread:방','{}',200,1,1), ('twentyq',?1,'{}',200,1,1)",
                [wrapped],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    store.close().await.unwrap();
    assert_eq!(
        report(&path, 100),
        [
            ("review".into(), "player_id_reassigned".into(), 1),
            ("review".into(), "runtime_id_reassigned".into(), 1),
        ]
    );
    assert_eq!(
        report(&path, 0),
        [("stop".into(), "invalid_cutover_ms".into(), 1)]
    );
    let current = Store::open(&path).await.unwrap();
    current.close().await.unwrap();
    assert_eq!(
        report(&path, 100),
        [("stop".into(), "expected_schema_12".into(), 1)]
    );
}

#[tokio::test]
async fn reserved_room_normalization_and_temporary_player_ids_can_collide() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state/game.db");
    let store = upgrade::previous(&path).await;
    store
        .test_execute(
            "INSERT INTO game_runtime_sessions VALUES
         ('twentyq','roomthread:x','{}',200,1,1),
         ('twentyq','roomthread:x' || char(12288),'{}',200,1,1);
         INSERT INTO user_stats(rowid,id,chat_id,user_id,created_at,updated_at) VALUES
         (1,'a','room','u',1,1), (2,char(0) || '1','room','v',1,1)",
        )
        .await;
    store.close().await.unwrap();
    assert_eq!(
        report(&path, 100),
        [
            ("stop".into(), "player_staging_overlap".into(), 1),
            ("stop".into(), "runtime_target_collision".into(), 1),
        ]
    );
}

#[tokio::test]
async fn live_requests_reveal_shared_keys_but_do_not_prove_runtime_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state/game.db");
    let store = upgrade::previous(&path).await;
    store.test_execute(
        r#"INSERT INTO game_pending_messages(game,chat_id,user_id,payload,enqueued_at,expires_at) VALUES
           ('twentyq','roomthread:v1:cm9vbQ:MTAw','a','{"roomId":"room","threadId":"100"}',1,200),
           ('twentyq','roomthread:v1:cm9vbQ:MTAw','b','{"roomId":"roomthread:v1:cm9vbQ:MTAw"}',1,200);
           INSERT INTO iris_webhook_inbox(scope,message_id,ordering_key,payload,available_at,created_at,updated_at)
           SELECT 'twentyq','sha256:' || printf('%064x',id),'sha256:' || printf('%064x',1),
                  json_object('room',payload ->> 'roomId','threadId',payload ->> 'threadId'),1,1,1
           FROM game_pending_messages"#,
    ).await;
    store.close().await.unwrap();
    assert_eq!(
        report(&path, 100),
        [
            ("review".into(), "inbox_shared_key".into(), 1),
            ("review".into(), "pending_shared_key".into(), 1),
        ]
    );
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "UPDATE game_pending_messages SET claim_status='dead', claim_attempts=1,
         terminal_at=2, terminal_reason='inconsistent_identity' WHERE user_id='b';
         UPDATE iris_webhook_inbox SET status='manual_review', terminal_at=2,
         terminal_reason='inconsistent_identity' WHERE payload ->> 'room' <> 'room'",
    )
    .unwrap();
    drop(db);
    assert!(report(&path, 100).is_empty());
}
