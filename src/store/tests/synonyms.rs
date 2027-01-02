use super::*;
use crate::game::literal_key;
use crate::store::api::{Registration, Write};
use sqlitedb::Priority;
use std::assert_matches;

fn register(name: &str, aliases: &[&str]) -> Write {
    Write::Upsert(
        Registration::new(
            name.to_owned(),
            aliases.iter().copied().map(String::from).collect(),
        )
        .unwrap(),
    )
}

async fn shared_keys() -> (TempDir, Arc<Store>) {
    let (dir, store) = setup().await;
    store
        .write(Priority::Normal, |tx, _| {
            tx.execute_batch(
                r#"INSERT INTO game_synonyms VALUES
                    ('twentyq','ＰＵＲＲ','고 양 이',7),
                    ('twentyq','p u rr','고양이',8),
                    ('twentyq','meow!','고 양 이',9),
                    ('other','cat','다른 게임',10);
                INSERT INTO game_runtime_sessions VALUES
                    ('twentyq','room','{"target":"고양이","category":"organism","intro":""}',4102444800000,1,1)"#,
            )?;
            for (alias, name) in [("ＰＵＲＲ", "고 양 이"), ("p u rr", "고양이"), ("meow!", "고 양 이")] {
                tx.execute(
                    "UPDATE twentyq_synonym_keys SET alias_key=?2,canonical_key=?3 WHERE alias=?1",
                    [alias, &literal_key(alias), &literal_key(name)],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    (dir, store)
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
async fn newly_reserved_names_stay_out_of_stored_aliases_after_reopening() {
    let (dir, store) = shared_keys().await;
    store
        .update(register("고양이", &["사 과", "스 시", "오래된별명"]))
        .await
        .unwrap();
    store.update(register("파 리", &["파리시"])).await.unwrap();
    store.close().await.unwrap();
    let path = dir.path().join("state/game.db");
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
    assert_matches!(
        store.update(register("사과", &["새사과별명"])).await,
        Err(Error::InvalidData)
    );
    store.update(Write::Delete("사 과".into())).await.unwrap();
    store
        .update(register("사과", &["새사과별명"]))
        .await
        .unwrap();
    store.check().await.unwrap();
}

#[tokio::test]
async fn aliases_sharing_a_key_stay_readable_and_follow_updates_across_reopening() {
    let (dir, store) = shared_keys().await;
    assert_eq!(aliases(&store).await, json!(["meow!", "p u rr"]));
    assert_matches!(
        store.update(register("새이름", &["신규", "purr"])).await,
        Err(Error::InvalidData)
    );
    store.update(register("고양이", &["새별명"])).await.unwrap();
    store.update(Write::Delete("p u rr".into())).await.unwrap();
    assert_eq!(
        aliases(&store).await,
        json!(["meow!", "새별명", "ＰＵＲＲ"])
    );
    store.check().await.unwrap();
    store.close().await.unwrap();
    let path = dir.path().join("state/game.db");
    let reopened = Store::open(&path).await.unwrap();
    assert_eq!(
        aliases(&reopened).await,
        json!(["meow!", "새별명", "ＰＵＲＲ"])
    );
    reopened.check().await.unwrap();
}

#[tokio::test]
async fn a_corrupt_synonym_key_fails_the_check_and_the_inspection() {
    let (dir, store) = shared_keys().await;
    store.check().await.unwrap();
    store
        .test_execute("UPDATE twentyq_synonym_keys SET canonical_key='오염' WHERE alias='meow!'")
        .await;
    assert_matches!(store.check().await, Err(Error::InvalidData));
    store.close().await.unwrap();
    assert_matches!(
        Store::inspect(&dir.path().join("state/game.db")).await,
        Err(Error::InvalidData),
    );
}

#[tokio::test]
async fn normalized_conflicts_are_serialized_and_overwrite_or_rollback_is_atomic() {
    let (_temp, store) = setup().await;
    let (left, right) = tokio::join!(
        store.update(register("고양이", &["푸르르", "ＡBC"])),
        store.update(register("강아지", &["강쥐", "a b c"]))
    );
    assert_matches!(
        (left, right),
        (Ok(_), Err(Error::InvalidData)) | (Err(Error::InvalidData), Ok(_)),
    );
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
    assert_matches!(
        store.update(register("다른이름", &["원문", "실패"])).await,
        Err(Error::Sql(_))
    );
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
