#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use aws_lc_rs::digest::{SHA256, digest};
    use sqlitedb::rusqlite::{Connection, OpenFlags, params};
    use tempfile::TempDir;
    use twentyq::store::{Error, Origin, Store};

    async fn existing_state() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir_in("/dev/shm").unwrap();
        let path = dir.path().join("state/game.db");
        Store::create(&path).await.unwrap().close().await.unwrap();
        let mut db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        let tx = db.transaction().unwrap();
        tx.execute_batch(include_str!("fixtures/legacy_state.sql"))
            .unwrap();
        tx.commit().unwrap();
        (dir, path)
    }

    #[tokio::test]
    async fn opening_existing_state_preserves_sequences_history_and_unsettled_replies() {
        let (_dir, path) = existing_state().await;
        let store = Store::open(&path).await.unwrap();
        assert_eq!(store.origin().await.unwrap(), Origin::Imported);
        store.close().await.unwrap();
        assert!(matches!(Store::create(&path).await, Err(Error::NotEmpty)));
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let sql = "SELECT
        (SELECT applied_at FROM postgres_migrations) = '2026-11-01T00:00:00.123456+00:00'
        AND (SELECT seq FROM sqlite_sequence WHERE name='game_sessions') = 131
        AND (SELECT seq FROM sqlite_sequence WHERE name='game_logs')=911
        AND (SELECT expires_at % 1000 FROM iris_nonce)=1
        AND (SELECT instr(payload,'0.0123456789012345678901234567') FROM iris_webhook_inbox)>0
        AND (SELECT total_games_started FROM user_stats) = 2
        AND (SELECT category_stats_json -> 'FOOD' ->> 'bestTarget' FROM user_stats) = '사과'
        AND (SELECT completed_at % 1000 FROM game_sessions) = 12
        AND (SELECT status FROM iris_webhook_inbox) = 'manual_review'
        AND (SELECT status FROM iris_reply_outbox) = 'outcome_unknown'
        AND (SELECT chunks_sent FROM game_reply_chunk_cursor) = 1
        AND (SELECT client_request_id FROM iris_reply_outbox) = 'twentyq:v1:legacy:reply:0:c1'
        AND (SELECT secret ->> 'target' FROM game_runtime_sessions) = '고양이'
        AND NOT EXISTS (SELECT 1 FROM pragma_foreign_key_check)";
        assert!(db.query_one(sql, [], |r| r.get::<_, bool>(0)).unwrap());
    }

    #[tokio::test]
    async fn inspection_accepts_legacy_hash_and_null_votes_but_rejects_a_changed_reply() {
        let (_dir, path) = existing_state().await;
        let prefix = "가".repeat(500);
        let bytes =
            format!(r#"{{"chatId":"room","type":"final","text":"{prefix}\u003c\u0026\u003e"}}"#);
        let db = Connection::open(&path).unwrap();
        db.execute(
            "UPDATE iris_reply_outbox SET payload=json_set(payload,'$.text',?1),payload_hash=?2",
            params![
                format!("{prefix}<&>"),
                hex::encode(digest(&SHA256, bytes.as_bytes()))
            ],
        )
        .unwrap();
        db.execute_batch("UPDATE game_runtime_judge_consensus SET votes='null',consensus='null'")
            .unwrap();
        assert_eq!(Store::inspect(&path).await.unwrap(), Origin::Imported);
        db.execute_batch(
            "UPDATE iris_reply_outbox SET payload=json_set(payload,'$.text','changed')",
        )
        .unwrap();
        std::assert_matches!(Store::inspect(&path).await, Err(Error::InvalidData));
    }

    #[tokio::test]
    async fn multiple_hints_require_matching_history() {
        let (_dir, path) = existing_state().await;
        let db = Connection::open(&path).unwrap();
        db.execute_batch("UPDATE game_runtime_hint_counts SET count=2")
            .unwrap();
        std::assert_matches!(Store::inspect(&path).await, Err(Error::InvalidData));
        db.execute_batch(
            "INSERT INTO game_runtime_history(game,chat_id,item,expires_at,created_at)
             SELECT game,chat_id,json_set(item,'$.question','힌트 #2','$.answer','네 발로 걷습니다'),
             expires_at,created_at+1 FROM game_runtime_history",
        )
        .unwrap();
        assert_eq!(Store::inspect(&path).await.unwrap(), Origin::Imported);
    }

    #[tokio::test]
    async fn inspection_rejects_invalid_category_maps_and_overflowing_aliases() {
        let (_dir, path) = existing_state().await;
        let db = Connection::open(&path).unwrap();
        for invalid in [
            serde_json::json!([]),
            serde_json::json!({"FOOD":{"gamesCompleted":-1}}),
            serde_json::json!({"FOOD":{"gamesCompleted":u32::MAX},"음식":{"gamesCompleted":1}}),
        ] {
            db.execute(
                "UPDATE user_stats SET category_stats_json=?1",
                [invalid.to_string()],
            )
            .unwrap();
            std::assert_matches!(Store::inspect(&path).await, Err(Error::InvalidData));
        }
    }
}
