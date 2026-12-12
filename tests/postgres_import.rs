#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Seek, Write};

    use sqlitedb::rusqlite::{Connection, OpenFlags};
    use twentyq::store::{Error, Origin, Store};

    const SOURCE: &str = "twentyq_fixture";
    const SAMPLE: &str = include_str!("fixtures/postgres19.jsonl");

    fn snapshot(data: &str) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(data.as_bytes()).unwrap();
        file.rewind().unwrap();
        file
    }

    #[tokio::test]
    async fn imports_every_table_preserves_the_ledger_and_never_resets_sequences() {
        let dir = tempfile::tempdir_in("/dev/shm").unwrap();
        let path = dir.path().join("store/db");
        let report = Store::import_postgres(&path, SOURCE, snapshot(SAMPLE))
            .await
            .unwrap();
        assert_eq!(report.tables.len(), 25);
        assert!(report.tables.values().all(|n| *n == 1));
        let store = Store::open(&path).await.unwrap();
        assert_eq!(store.origin().await.unwrap(), Origin::Imported);
        assert_eq!(store.due_scopes("", 32).await.unwrap(), ["room"]);
        store.close().await.unwrap();
        assert!(matches!(
            Store::import_postgres(&path, SOURCE, snapshot(SAMPLE)).await,
            Err(Error::NotEmpty)
        ));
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

    fn revise(table: &str, change: impl FnOnce(&mut serde_json::Value)) -> String {
        use sha2::{Digest, Sha256};
        let mut lines = SAMPLE.lines();
        let header = lines
            .find(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["name"] == table)
            .unwrap();
        assert!(header.contains("columns"));
        let original = lines.next().unwrap();
        let mut row: serde_json::Value = serde_json::from_str(original).unwrap();
        let mut data = serde_json::from_str(row["data"].as_str().unwrap()).unwrap();
        change(&mut data);
        let data = data.to_string();
        row["sha256"] = hex::encode(Sha256::digest(data.as_bytes())).into();
        row["data"] = data.into();
        SAMPLE.replace(original, &row.to_string())
    }

    fn interrupted(data: &mut serde_json::Value) {
        data["claim_status"] = "claimed".into();
        data["claim_token"] = "abandoned".into();
        data["claim_attempts"] = 1.into();
        data["lease_until"] = "2020-01-01T00:00:00Z".into();
    }

    #[tokio::test]
    async fn settled_continuation_from_go_keeps_its_place_and_resets_attempts() {
        let dir = tempfile::tempdir_in("/dev/shm").unwrap();
        let path = dir.path().join("store/db");
        let sample = revise("game_pending_messages", |data| {
            interrupted(data);
            data["continuation_token"] = "abandoned".into();
            data["payload"]["isChainBatch"] = true.into();
            data["payload"]["batchQuestions"] = serde_json::json!(["높은가요"]);
        });
        Store::import_postgres(&path, SOURCE, snapshot(&sample))
            .await
            .unwrap();
        let store = Store::open(&path).await.unwrap();
        let job = store
            .claim_pending("room", std::time::Duration::from_secs(30))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.attempts(), 1);
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn source_mismatch_corruption_or_truncation_leaves_no_origin_and_no_partial_rows() {
        for sample in [
            revise("game_pending_messages", interrupted),
            revise("game_pending_messages", |data| {
                data["payload"]["userId"] = "unexpected".into();
            }),
            revise("game_pending_messages", |data| {
                data["payload"]["content"] = "".into();
            }),
            revise("game_runtime_sessions", |data| {
                data["secret"]["target"] = "".into();
            }),
            revise("iris_webhook_inbox", |data| {
                data["status"] = "processing".into();
                data["claim_token"] = "old".into();
                data["lease_until"] = "2020-01-01T00:00:00Z".into();
                data["terminal_at"] = serde_json::Value::Null;
                data["terminal_reason"] = serde_json::Value::Null;
            }),
            SAMPLE.replace(SOURCE, "unexpected_source"),
            SAMPLE.replace("고양이", "changed"),
            SAMPLE.replacen(r#""sequence" : 131"#, r#""sequence" : null"#, 1),
            SAMPLE.replacen(r#""rows" : 1"#, r#""rows" : 2"#, 1),
            SAMPLE.replace(r#"{"kind":"end"}"#, ""),
            format!("{SAMPLE}trailing"),
        ] {
            assert_rolled_back(&sample).await;
        }
    }

    #[tokio::test]
    async fn invalid_category_maps_and_overflowing_aliases_cannot_be_imported() {
        for invalid in [
            serde_json::json!([]),
            serde_json::json!({"FOOD":{"gamesCompleted":-1}}),
            serde_json::json!({"FOOD":{"gamesCompleted":u32::MAX},"음식":{"gamesCompleted":1}}),
        ] {
            let sample = revise("user_stats", |row| row["category_stats_json"] = invalid);
            assert_rolled_back(&sample).await;
        }
    }

    async fn assert_rolled_back(sample: &str) {
        assert_ne!(sample, SAMPLE);
        let dir = tempfile::tempdir_in("/dev/shm").unwrap();
        let path = dir.path().join("state/game.db");
        assert!(matches!(
            Store::import_postgres(&path, SOURCE, snapshot(sample)).await,
            Err(Error::Snapshot)
        ));
        assert!(matches!(
            Store::open(&path).await,
            Err(Error::MissingOrigin)
        ));
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_empty(&db);
    }

    fn assert_empty(db: &Connection) {
        let remaining: i64 = db
            .query_one(
                "SELECT (SELECT count(*) FROM audit_logs) +
            (SELECT count(*) FROM user_stats) + (SELECT count(*) FROM game_sessions) +
            (SELECT count(*) FROM twentyq_state_origin)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0);
    }
}
