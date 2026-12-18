use super::*;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn version_eight_exports_only_totals_without_migrating_or_overwriting() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    let db = dir.path().join("state/game.db");
    let store = Store::connect(&db).await.unwrap();
    store.db.migrate(&MIGRATIONS[..8]).await.unwrap();
    store
        .test_execute("INSERT INTO twentyq_state_origin VALUES(1,'fresh',NULL,1)")
        .await;
    store
        .test_execute(include_str!("../../../tests/fixtures/legacy_state.sql"))
        .await;
    store
        .test_execute(
            "INSERT INTO game_sessions VALUES
        (2,'complete','room','food','사과','CORRECT',1,17,1,1,1);
        INSERT INTO game_logs VALUES
        (2,'room','u','user','food',17,1,0,'CORRECT','사과',1,1,'complete')",
        )
        .await;
    store.close().await.unwrap();
    let before = std::fs::read(&db).unwrap();
    assert_eq!(Store::inspect(&db).await.unwrap(), Origin::Imported);
    let output = dir.path().join("games.jsonl");
    std::assert_matches!(
        ReplayExport::Transcripts.write(&db, &output),
        Err(ExportError::Legacy)
    );
    assert_eq!(ReplayExport::Totals.write(&db, &output).unwrap(), (1, 1));
    let content = std::fs::read_to_string(&output).unwrap();
    let row: Value = jsonv::from_str(&content).unwrap();
    assert_eq!(
        row,
        json!({
            "category":"food", "topic_sha256":crate::scope::digest("사과".as_bytes()),
            "result":"CORRECT", "hints":1,
            "players":[{"questions":17,"wrong":0,"won":true}]
        })
    );
    assert!(ReplayExport::Totals.write(&db, &output).is_err());
    assert_eq!(std::fs::read_to_string(&output).unwrap(), content);
    assert!(std::fs::read(&db).unwrap().eq(&before));
    Store::open(&db).await.unwrap().close().await.unwrap();
    assert_eq!(Store::inspect(&db).await.unwrap(), Origin::Imported);
    let after = dir.path().join("after.jsonl");
    std::assert_matches!(
        ReplayExport::Transcripts.write(&db, &after),
        Err(ExportError::Empty(0))
    );
    assert!(!after.exists());
    assert_eq!(ReplayExport::Totals.write(&db, &after).unwrap(), (1, 1));
    assert_eq!(std::fs::read_to_string(&after).unwrap(), content);
}

#[tokio::test]
async fn replay_export_does_not_ignore_nonempty_sidecars() {
    let (dir, store) = setup().await;
    store.close().await.unwrap();
    let db = dir.path().join("state/game.db");
    let output = dir.path().join("replay.jsonl");
    for suffix in ["-journal", "-wal"] {
        let sidecar = db.with_file_name(format!("game.db{suffix}"));
        std::fs::write(&sidecar, b"unsettled").unwrap();
        std::assert_matches!(
            ReplayExport::Totals.write(&db, &output),
            Err(ExportError::Snapshot(Error::WalRecoveryRequired))
        );
        assert!(!output.exists());
        std::fs::remove_file(sidecar).unwrap();
    }
}

#[tokio::test]
async fn expired_transcripts_are_excluded_before_cleanup_without_expiring_stats() {
    let (dir, store) = setup().await;
    let path = dir.path().join("state/game.db");
    store.test_execute("INSERT INTO game_sessions VALUES
        (1,'expired','room','food','사과','CORRECT',1,0,0,1,1);
        INSERT INTO game_logs VALUES(1,'room','u','user','food',0,0,0,'CORRECT','사과',1,1,'expired');
        INSERT INTO game_replay_transcripts VALUES('expired','{}',42)").await;
    store.close().await.unwrap();
    let output = dir.path().join("output.jsonl");
    std::assert_matches!(
        ReplayExport::Transcripts.write(&path, &output),
        Err(ExportError::Empty(0))
    );
    assert!(!output.exists());
    assert_eq!(ReplayExport::Totals.write(&path, &output).unwrap(), (1, 0));
    let store = Store::open(&path).await.unwrap();
    store.clock.millis.store(41, Ordering::Relaxed);
    assert_eq!(store.cleanup().await.unwrap().deleted, 0);
    store.clock.millis.store(42, Ordering::Relaxed);
    assert_eq!(store.cleanup().await.unwrap().deleted, 1);
    store.close().await.unwrap();
    let copy = dir.path().join("again.jsonl");
    assert_eq!(ReplayExport::Totals.write(&path, &copy).unwrap(), (1, 0));
    assert_eq!(std::fs::read(output).unwrap(), std::fs::read(copy).unwrap());
}

async fn create_version_nine(db: &Path) {
    let store = Store::connect(db).await.unwrap();
    store.db.migrate(&MIGRATIONS[..9]).await.unwrap();
    store
        .test_execute(
            "INSERT INTO twentyq_state_origin VALUES(1,'fresh',NULL,1);
        INSERT INTO game_sessions VALUES(1,'game','room','food','사과','CORRECT',1,0,0,1,1);
        INSERT INTO game_logs VALUES(1,'room','u','name','food',0,0,0,'CORRECT','사과',1,1,'game')",
        )
        .await;
    store
        .write(Priority::Normal, |tx, _| {
            let data = json!({"topic_sha256":crate::scope::digest("사과".as_bytes()),
            "transcript_v1":{"hint_after":null,"questions":[]}});
            tx.execute(
                include_str!("../queries/save_replay.sql"),
                params!["game", data.to_string(), i64::MAX],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    store.close().await.unwrap();
}

#[tokio::test]
async fn version_nine_replays_survive_the_failure_migration() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    let db = dir.path().join("state/game.db");
    create_version_nine(&db).await;
    let before = dir.path().join("old.jsonl");
    let out = dir.path().join("failures.jsonl");
    let original = std::fs::read(&db).unwrap();
    assert_eq!(Store::inspect(&db).await.unwrap(), Origin::Fresh);
    std::assert_matches!(
        ReplayExport::Failures.write(&db, &out),
        Err(ExportError::LegacyFailures)
    );
    assert_eq!(
        ReplayExport::Transcripts.write(&db, &before).unwrap(),
        (1, 0)
    );
    assert!(std::fs::read(&db).unwrap().eq(&original));
    Store::open(&db).await.unwrap().close().await.unwrap();
    let after = dir.path().join("new.jsonl");
    assert_eq!(
        ReplayExport::Transcripts.write(&db, &after).unwrap(),
        (1, 0)
    );
    assert!(
        std::fs::read(before)
            .unwrap()
            .eq(&std::fs::read(after).unwrap())
    );
    std::assert_matches!(
        ReplayExport::Failures.write(&db, &out),
        Err(ExportError::NoFailures(0))
    );
    assert!(!out.exists());
}

#[tokio::test]
async fn replay_failures_expire_independently_and_malformed_rows_are_not_exported() {
    let (dir, store) = setup().await;
    let db = dir.path().join("state/game.db");
    store
        .test_execute(
            "INSERT INTO game_replay_failures(failure,expires_at)
        VALUES('{}',42),('{}',9223372036854775807)",
        )
        .await;
    store.close().await.unwrap();
    let file = dir.path().join("failure.jsonl");
    std::assert_matches!(
        ReplayExport::Failures.write(&db, &file),
        Err(ExportError::NoFailures(1))
    );
    assert!(!file.exists());
    let store = Store::open(&db).await.unwrap();
    store.clock.millis.store(41, Ordering::Relaxed);
    assert_eq!(store.cleanup().await.unwrap().deleted, 0);
    store.clock.millis.store(42, Ordering::Relaxed);
    assert_eq!(store.cleanup().await.unwrap().deleted, 1);
    store.close().await.unwrap();
    std::assert_matches!(
        ReplayExport::Failures.write(&db, &file),
        Err(ExportError::NoFailures(1))
    );
}
