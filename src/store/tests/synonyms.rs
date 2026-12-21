use super::*;
use crate::store::api::{Registration, Write};
use sqlitedb::rusqlite::Connection;

fn register(name: &str, aliases: &[&str]) -> Write {
    Write::Upsert(
        Registration::new(
            name.to_owned(),
            aliases.iter().copied().map(String::from).collect(),
        )
        .unwrap(),
    )
}

async fn legacy(path: &Path) {
    let store = Store::connect(path).await.unwrap();
    store.db.migrate(&MIGRATIONS[..7]).await.unwrap();
    store.test_execute(r#"INSERT INTO twentyq_state_origin VALUES(1,'fresh',NULL,1);
        INSERT INTO game_synonyms VALUES
            ('twentyq','ＰＵＲＲ','고 양 이',7),
            ('twentyq','p u rr','고양이',8),
            ('twentyq','meow!','고 양 이',9),
            ('other','cat','다른 게임',10);
        WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<600)
        INSERT INTO game_synonyms SELECT 'twentyq','명칭'||i,'모음'||i,i FROM ids;
        INSERT INTO game_runtime_sessions VALUES
            ('twentyq','room','{"target":"고양이","category":"organism","intro":""}',4102444800000,1,1)"#).await;
    store.close().await.unwrap();
}

async fn aliases(store: &Store) -> Value {
    let round = store
        .round("room".into(), "u1".into())
        .await
        .unwrap()
        .unwrap();
    round.topic.details["aliases"].clone()
}

#[tokio::test]
async fn newly_reserved_names_stay_out_of_legacy_aliases_after_reopening() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    let path = dir.path().join("state/game.db");
    legacy(&path).await;
    let store = Store::open(&path).await.unwrap();
    store
        .update(register("고양이", &["사 과", "스 시", "오래된별명"]))
        .await
        .unwrap();
    store.update(register("파 리", &["파리시"])).await.unwrap();
    store.close().await.unwrap();
    let store = Store::open(&path).await.unwrap();
    assert_eq!(
        aliases(&store).await,
        json!(["meow!", "p u rr", "오래된별명"])
    );
    store.test_execute(r#"UPDATE game_runtime_sessions SET secret='{"target":"파리","category":"organism","intro":""}'"#).await;
    let round = store
        .round("room".into(), "u1".into())
        .await
        .unwrap()
        .unwrap();
    assert!(!round.topic.details.contains_key("aliases"));
    assert!(matches!(
        store.update(register("사과", &["새사과별명"])).await,
        Err(Error::InvalidData)
    ));
    store.update(Write::Delete("사 과".into())).await.unwrap();
    store
        .update(register("사과", &["새사과별명"]))
        .await
        .unwrap();
    store.check().await.unwrap();
}

#[tokio::test]
async fn a_legacy_dictionary_is_read_only_on_inspection_and_indexed_on_open() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    let path = dir.path().join("state/game.db");
    legacy(&path).await;
    assert_eq!(Store::inspect(&path).await.unwrap(), Origin::Fresh);
    {
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert!(!db.table_exists(None, "twentyq_synonym_keys").unwrap());
    }
    let store = Store::open(&path).await.unwrap();
    assert_eq!(aliases(&store).await, json!(["meow!", "p u rr"]));
    store.db.read(|db| -> Result<(),Error> {
        let valid:bool=db.query_one("SELECT
            (SELECT count(*) FROM twentyq_synonym_keys WHERE alias_key IS NOT NULL)=603
            AND (SELECT count(*) FROM game_synonyms)=604
            AND (SELECT count(*) FROM twentyq_synonym_keys WHERE alias_key='purr')=2
            AND (SELECT sum(updated_at) FROM game_synonyms WHERE canonical IN ('고 양 이','고양이'))=24
            AND (SELECT count(*) FROM sqlitedb_migrations)=?1",[i64::try_from(MIGRATIONS.len()).unwrap()],|r|r.get(0))?;
        assert!(valid);
        Ok(())
    }).await.unwrap();
    assert!(matches!(
        store.update(register("새이름", &["신규", "purr"])).await,
        Err(Error::InvalidData)
    ));
    store.update(register("고양이", &["새별명"])).await.unwrap();
    store.update(Write::Delete("p u rr".into())).await.unwrap();
    assert_eq!(
        aliases(&store).await,
        json!(["meow!", "새별명", "ＰＵＲＲ"])
    );
    store.check().await.unwrap();
    store.close().await.unwrap();
    let reopened = Store::open(&path).await.unwrap();
    assert_eq!(
        aliases(&reopened).await,
        json!(["meow!", "새별명", "ＰＵＲＲ"])
    );
    reopened.check().await.unwrap();
}

#[tokio::test]
async fn interrupted_backfill_is_resumable_and_does_not_tolerate_corrupt_keys() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    let path = dir.path().join("state/game.db");
    legacy(&path).await;
    let store = Store::connect(&path).await.unwrap();
    store.db.migrate(MIGRATIONS).await.unwrap();
    store.test_execute("UPDATE twentyq_synonym_keys SET alias_key='purr',canonical_key='고양이' WHERE alias='ＰＵＲＲ'").await;
    store.close().await.unwrap();
    let store = Store::open(&path).await.unwrap();
    assert_eq!(aliases(&store).await, json!(["meow!", "p u rr"]));
    store.check().await.unwrap();
    store
        .test_execute("UPDATE twentyq_synonym_keys SET canonical_key='오염' WHERE alias='meow!'")
        .await;
    assert!(matches!(store.check().await, Err(Error::InvalidData)));
    store.close().await.unwrap();
    assert!(matches!(
        Store::inspect(&path).await,
        Err(Error::InvalidData)
    ));
}

#[tokio::test]
async fn normalized_conflicts_are_serialized_and_overwrite_or_rollback_is_atomic() {
    let (_temp, store) = setup().await;
    let (left, right) = tokio::join!(
        store.update(register("고양이", &["푸르르", "ＡBC"])),
        store.update(register("강아지", &["강쥐", "a b c"]))
    );
    assert!(matches!(
        (left, right),
        (Ok(_), Err(Error::InvalidData)) | (Err(Error::InvalidData), Ok(_))
    ));
    store
        .db
        .read(|db| -> Result<(), Error> {
            let count: i64 =
                db.query_one("SELECT count(*) FROM game_synonyms", [], |r| r.get(0))?;
            assert_eq!(count, 2);
            Ok(())
        })
        .await
        .unwrap();
    store.update(register("이전", &["원문"])).await.unwrap();
    store.update(register("변경", &["원문"])).await.unwrap();
    store.test_execute("CREATE TEMP TRIGGER fail_second BEFORE UPDATE ON twentyq_synonym_keys WHEN NEW.alias='실패' BEGIN SELECT RAISE(ABORT,'failed key'); END;").await;
    assert!(matches!(
        store.update(register("다른이름", &["원문", "실패"])).await,
        Err(Error::Sql(_))
    ));
    store
        .db
        .read(|db| -> Result<(), Error> {
            let valid: bool = db.query_one(
                "SELECT
            (SELECT canonical FROM game_synonyms WHERE alias='원문')='변경'
            AND (SELECT canonical_key FROM twentyq_synonym_keys WHERE alias='원문')='변경'
            AND NOT EXISTS(SELECT 1 FROM game_synonyms WHERE alias='실패')
            AND NOT EXISTS(SELECT 1 FROM twentyq_synonym_keys WHERE alias='실패')",
                [],
                |r| r.get(0),
            )?;
            assert!(valid);
            Ok(())
        })
        .await
        .unwrap();
    store.check().await.unwrap();
}

#[tokio::test]
async fn backfill_reports_unwritten_keys_and_can_resume_after_interruption() {
    let (_temp, store) = setup().await;
    store
        .test_execute(
            "INSERT INTO game_synonyms VALUES ('twentyq','미처리','기존',1);
        CREATE TEMP TRIGGER skip_key BEFORE UPDATE ON twentyq_synonym_keys
        WHEN NEW.alias='미처리' BEGIN SELECT RAISE(IGNORE); END;",
        )
        .await;
    assert!(matches!(
        store.index_synonyms().await,
        Err(Error::InvalidData)
    ));
    store.test_execute("DROP TRIGGER skip_key").await;
    let (a, b) = tokio::join!(store.index_synonyms(), store.index_synonyms());
    a.unwrap();
    b.unwrap();
    assert!(matches!(
        store.update(register("미처리", &["새별명"])).await,
        Err(Error::InvalidData)
    ));
    store.check().await.unwrap();
}
