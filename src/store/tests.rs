mod commit;
mod flow;
mod plans;
mod queue;
use std::sync::Arc;

use bytes::Bytes;
use envutil::SecretString;
use http::{Request, StatusCode, header};
use http_body_util::Full;
use iris_client::webhook::{self, Handler};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::scope::{Scope, token};

const WEBHOOK_KEY: &str = "local-only-test-webhook";

pub(super) async fn setup() -> (TempDir, Arc<Store>) {
    let temp = tempfile::tempdir_in("/dev/shm").unwrap();
    let store = Store::create(&temp.path().join("state/game.db"))
        .await
        .unwrap();
    (temp, Arc::new(store))
}

impl Store {
    pub(crate) async fn wait_for_replay_delivery(&self) {
        loop {
            let ready = self.db.read(|db| -> Result<bool, Error> {
                let sql = "SELECT NOT EXISTS (SELECT 1 FROM iris_reply_outbox WHERE status != 'accepted')";
                Ok(db.query_one(sql, [], |row| row.get(0))?)
            }).await.unwrap();
            if ready {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    pub(crate) fn advance_replay_clock(&self) {
        self.clock.millis.store(
            self.now().unwrap() + 30_001,
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

fn handler(store: &Arc<Store>) -> Handler<Inbox, Inbox> {
    store
        .webhook("/스자", &SecretString::new(WEBHOOK_KEY.into()))
        .unwrap()
}

fn message(id: &str, text: &str) -> Value {
    json!({"messageId":id, "room":"room", "userId":"user", "sender":"guest", "text":text, "chatLogId":"100", "type":"1"})
}

fn signed(body: &Value, id: &str) -> Request<Full<Bytes>> {
    let mut request = Request::post("https://bot.test/webhook/iris")
        .header(header::HOST, "bot.test")
        .header(header::CONTENT_TYPE, "application/json")
        .header(iris_client::HEADER_IRIS_MESSAGE_ID, id)
        .body(Bytes::from(body.to_string()))
        .unwrap();
    iris_client::webhooksign::sign_request(&mut request, WEBHOOK_KEY).unwrap();
    *request.uri_mut() = "/webhook/iris".parse().unwrap();
    request.map(Full::new)
}

fn scope(value: &Value) -> Result<Scope, crate::scope::Error> {
    let message = webhook::decode_message(value.to_string().as_bytes()).unwrap();
    Scope::from_message(&message, "/스자")
}

#[test]
fn threadless_start_uses_log_but_ordinary_messages_keep_the_root() {
    let start = message("one", "/스자 시작 생물");
    let thread = scope(&start).unwrap();
    assert_eq!(thread.id(), "roomthread:v1:cm9vbQ:MTAw");
    assert_eq!(thread.room(), "room");
    let mut question = message("two", "/스자 동물인가요");
    assert_eq!(scope(&question).unwrap().id(), "room");
    question["threadId"] = json!("100");
    assert_eq!(scope(&question).unwrap().id(), thread.id());
}

#[test]
fn start_requires_a_log_id_except_with_an_explicit_thread_or_non_text_message() {
    let mut start = message("one", "/스자 시작 생물");
    start["chatLogId"] = json!("");
    assert!(matches!(
        scope(&start),
        Err(crate::scope::Error::StartThread)
    ));
    start["threadId"] = json!("existing");
    assert_eq!(scope(&start).unwrap().thread(), Some("existing"));
    start["type"] = json!("2");
    start["threadId"] = json!("");
    assert_eq!(scope(&start).unwrap().id(), "room");
}

#[tokio::test]
async fn fresh_is_explicit_and_exclusive_and_reopen_checks_origin() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state/game.db");
    assert!(matches!(
        Store::open(&path).await,
        Err(Error::MissingOrigin)
    ));
    assert!(!path.exists());
    let store = Store::create(&path).await.unwrap();
    assert!(matches!(
        Store::open(&path).await,
        Err(Error::Database(sqlitedb::Error::InUse))
    ));
    assert!(matches!(Store::create(&path).await, Err(Error::NotEmpty)));
    assert_eq!(store.origin().await.unwrap(), Origin::Fresh);
    store.close().await.unwrap();
    let reopened = Store::open(&path).await.unwrap();
    assert_eq!(reopened.origin().await.unwrap(), Origin::Fresh);
    reopened
        .write(Priority::Normal, |tx, _| {
            tx.execute("DELETE FROM twentyq_state_origin", [])?;
            Ok(())
        })
        .await
        .unwrap();
    reopened.close().await.unwrap();
    assert!(matches!(
        Store::open(&path).await,
        Err(Error::MissingOrigin)
    ));
    assert!(matches!(Store::create(&path).await, Err(Error::NotEmpty)));
}

#[tokio::test]
async fn migrations_use_the_bundled_engine_and_durable_writer() {
    let (_temp, store) = setup().await;
    store.write(Priority::Normal, |tx, _| {
        let version: String = tx.query_row("SELECT sqlite_version()", [], |row| row.get(0))?;
        let mut stmt = tx.prepare("PRAGMA compile_options")?;
        let options: Vec<String> = stmt.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?;
        println!("SQLite {version}, STAT4={}, {} compile options", options.iter().any(|flag| flag == "ENABLE_STAT4"), options.len());
        assert_eq!(version, rusqlite::version());
        let (journal, sync, foreign): (String, i64, i64) = tx.query_row(
            "SELECT journal_mode, synchronous, foreign_keys FROM pragma_journal_mode, pragma_synchronous, pragma_foreign_keys", [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        assert_eq!((journal.as_str(), sync, foreign), ("wal", 2, 1));
        let violations: i64 = tx.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r.get(0))?;
        assert_eq!(violations, 0);
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn signed_message_is_durable_and_a_duplicate_does_not_replace_it() {
    let (temp, store) = setup().await;
    let inbox = handler(&store);
    let original = message("msg-1", "/스자 시작");
    let mut unsigned = signed(&original, "msg-1");
    unsigned
        .headers_mut()
        .remove(iris_client::HEADER_IRIS_SIGNATURE);
    assert_eq!(inbox.handle(unsigned).await, StatusCode::UNAUTHORIZED);
    assert_ne!(
        inbox.handle(signed(&original, "msg-2")).await,
        StatusCode::OK
    );
    assert_eq!(
        inbox.handle(signed(&original, "msg-1")).await,
        StatusCode::OK
    );
    assert_eq!(
        inbox
            .handle(signed(&message("msg-1", "다른 본문"), "msg-1"))
            .await,
        StatusCode::OK
    );
    inbox.close().await;
    drop(inbox);
    Arc::into_inner(store).unwrap().close().await.unwrap();
    let store = Store::open(&temp.path().join("state/game.db"))
        .await
        .unwrap();
    store
        .db
        .read(move |conn| -> Result<_, Error> {
            let (id, key, raw): (String, String, String) = conn.query_one(
                "SELECT message_id, ordering_key, payload FROM iris_webhook_inbox",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            assert_eq!(id, token("msg-1"));
            assert_eq!(key, token(&scope(&original).unwrap().id()));
            assert_eq!(raw, original.to_string());
            Ok(())
        })
        .await
        .unwrap();
    store.close().await.unwrap();
}

#[tokio::test]
async fn nonce_deadline_fails_before_admission_without_a_late_insert() {
    let (_temp, store) = setup().await;
    let inbox = handler(&store);
    let (started, started_rx) = tokio::sync::oneshot::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let hold = store.write(Priority::Normal, move |_, _| {
        started.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(())
    });
    let submit = async {
        started_rx.await.unwrap();
        let status = inbox
            .handle(signed(&message("deadline", "/스자"), "deadline"))
            .await;
        release.send(()).unwrap();
        status
    };
    let (blocked, status) = tokio::join!(hold, submit);
    blocked.unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    store.write(Priority::Normal, |tx, _| {
        let rows: i64 = tx.query_row("SELECT (SELECT count(*) FROM iris_nonce) + (SELECT count(*) FROM iris_webhook_inbox)", [], |r| r.get(0))?;
        assert_eq!(rows, 0);
        Ok(())
    }).await.unwrap();
}

pub async fn imported() -> (TempDir, Arc<Store>) {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    let path = dir.path().join("state/game.db");
    let source = std::fs::File::open(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/postgres19.jsonl"
    ))
    .unwrap();
    Store::import_postgres(&path, "twentyq_fixture", source)
        .await
        .unwrap();
    let store = Arc::new(Store::open(&path).await.unwrap());
    store
        .clock
        .millis
        .store(1_794_399_140_000, std::sync::atomic::Ordering::Relaxed);
    (dir, store)
}

pub async fn queue_question(store: &Store, scope: &'static str, content: &'static str) {
    store
        .write(Priority::Normal, move |tx, clock| {
            let now = clock.now()?;
            let secret = json!({"target":"고양이","category":"organism","intro":"동물"});
            tx.execute(
                include_str!("queries/save_round.sql"),
                params![scope, secret.to_string(), now + 600_000, now],
            )?;
            let payload =
                json!({"messageId":scope,"content":content,"roomId":scope,"isChainBatch":false});
            tx.query_one(
                include_str!("queries/pending_insert.sql"),
                params![scope, "user", payload.to_string(), now, now + 300_000],
                |_| Ok(()),
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn upgrading_an_active_database_backfills_counts_and_rollbacks_leave_them_intact() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    let path = dir.path().join("db/existing.sqlite");
    seed_before_counts(&path).await;
    let upgraded = Store::open(&path).await.unwrap();
    let result: Result<(), Error> = upgraded
        .write(Priority::Normal, |tx, _| {
            tx.execute("DELETE FROM iris_webhook_inbox", [])?;
            tx.execute("UPDATE iris_reply_outbox SET status='accepted'", [])?;
            Err(Error::Stale)
        })
        .await;
    assert!(matches!(result, Err(Error::Stale)));
    upgraded
        .write(Priority::Normal, |tx, _| {
            let total = |status: &str| -> Result<i64, Error> {
                Ok(tx.query_one(
                    "SELECT coalesce(sum(total),0) FROM queue_counts WHERE status=?1",
                    [status],
                    |r| r.get(0),
                )?)
            };
            assert_eq!(total("pending")?, 2);
            assert_eq!(total("accepted")?, 0);
            tx.execute("DELETE FROM iris_webhook_inbox", [])?;
            tx.execute("UPDATE iris_reply_outbox SET status='accepted'", [])?;
            assert_eq!(total("pending")?, 0);
            assert_eq!(total("accepted")?, 1);
            Ok(())
        })
        .await
        .unwrap();
    upgraded.close().await.unwrap();
}

#[tokio::test]
async fn concurrent_webhooks_acknowledge_only_committed_unique_messages() {
    let (_dir, store) = setup().await;
    let inbox = handler(&store);
    let mut requests = tokio::task::JoinSet::new();
    let shared = Arc::new(inbox);
    for n in 0..64 {
        let client = Arc::clone(&shared);
        let id = format!("burst-{}", n % 32);
        requests.spawn(async move {
            client
                .handle(signed(&message(&id, "/스자 모델"), &id))
                .await
        });
    }
    while let Some(outcome) = requests.join_next().await {
        assert_eq!(outcome.unwrap(), StatusCode::OK);
    }
    shared.close().await;
    drop(shared);
    store.write_tasks.close();
    store.write_tasks.wait().await;
    store.db.read(|db| -> Result<(), Error> {
        let sql = "SELECT (SELECT count(*) FROM iris_nonce),
                          (SELECT count(*) FROM iris_webhook_inbox),
                          (SELECT total FROM queue_counts WHERE worker='webhook_inbox' AND status='pending')";
        let counts:(i64,i64,i64)=db.query_one(sql,[],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
        assert_eq!(counts,(64,32,32));
        Ok(())
    }).await.unwrap();
}

async fn seed_before_counts(path: &Path) {
    let original = Store::connect(path).await.unwrap();
    original.db.migrate(&MIGRATIONS[..6]).await.unwrap();
    original
        .write(Priority::Normal, |tx, _| {
            tx.execute(RECORD_ORIGIN, params!["fresh", Option::<String>::None, 1])?;
            tx.execute(
                include_str!("queries/admit.sql"),
                params![token("one"), token("room"), "{}", 1],
            )?;
            tx.execute(
                include_str!("queries/admit_reply.sql"),
                params![
                    "one",
                    "reply",
                    0,
                    "room",
                    "twentyq:v1:one:reply:0",
                    "{}",
                    crate::scope::digest(b"{}"),
                    1,
                    100,
                    1
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    original.close().await.unwrap();
}
