mod commit;
mod flow;
mod plans;
mod queue;
mod replay;
mod synonyms;
use crate::store::clock::Clock;
use crate::store::origin::MIGRATIONS;
use sqlitedb::Priority;
use sqlitedb::rusqlite;
use sqlitedb::rusqlite::Connection;
use sqlitedb::rusqlite::Transaction;
use sqlitedb::rusqlite::params;
use std::assert_matches;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant as StdInstant;
use std::time::UNIX_EPOCH;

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

pub async fn pre_template_store(path: &Path) {
    let store = Store::connect(path).await.unwrap();
    store.db.migrate(&MIGRATIONS[..10]).await.unwrap();
    store
        .test_execute("INSERT INTO twentyq_state_origin VALUES(1,'fresh',NULL,1)")
        .await;
    store.close().await.unwrap();
}

impl Store {
    pub(crate) async fn claim_inbox(&self, duration: Duration) -> Result<Option<Claim>, Error> {
        let stop = tokio_util::sync::CancellationToken::new();
        Ok(self.claim_heads(duration, 1, stop).await?.pop())
    }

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

    pub(crate) async fn test_execute(&self, sql: &'static str) {
        self.write(Priority::Normal, move |tx, _| {
            tx.execute_batch(sql)?;
            Ok(())
        })
        .await
        .unwrap();
    }
}

fn handler(store: &Arc<Store>) -> Handler<Inbox, Inbox> {
    store
        .fixture_webhook("/스자", &SecretString::new(WEBHOOK_KEY.into()))
        .unwrap()
}

fn runtime_handler(store: &Arc<Store>) -> Handler<Inbox, Inbox> {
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
fn message_scope_rejects_non_addressable_identifiers_before_queueing() {
    let start = message("one", "/스자 시작 생물");
    for field in ["room", "threadId", "chatLogId"] {
        let mut bad = start.clone();
        bad[field] = json!("1\t2");
        assert!(
            matches!(scope(&bad), Err(crate::scope::Error::Identifier)),
            "{field}"
        );
    }
}

#[test]
fn scope_limits_count_unicode_scalars_in_each_component() {
    let mut start = message("one", "/스자 시작 생물");
    let full = "𐐀".repeat(256);
    start["room"] = json!(full);
    start["threadId"] = json!(full);
    let key = scope(&start).unwrap().id();
    assert_eq!(Scope::session_room(&key), Some(full.as_str()));
    for bad in ["x".repeat(257), "a\u{7f}b".into(), "a\u{0}b".into()] {
        assert!(Scope::new(&bad, None).is_err());
        assert!(Scope::new("42", Some(&bad)).is_err());
        assert!(Scope::session_room(&format!("roomthread:v2:2:42:{bad}")).is_none());
    }
}

#[test]
fn threadless_start_uses_log_but_ordinary_messages_keep_the_root() {
    let start = message("one", "/스자 시작 생물");
    let thread = scope(&start).unwrap();
    assert_eq!(thread.id(), "roomthread:v2:4:room:100");
    assert_eq!(thread.room(), "room");
    let mut question = message("two", "/스자 동물인가요");
    assert_eq!(scope(&question).unwrap().id(), "room");
    question["threadId"] = json!("100");
    assert_eq!(scope(&question).unwrap().id(), thread.id());
}

#[test]
fn scope_keys_are_unambiguous_for_unicode_delimiters_and_reserved_room_names() {
    let mut keys = std::collections::BTreeSet::new();
    for (room, thread) in [
        ("방:1", Some("1001")),
        ("a:b", Some("c")),
        ("a", Some("b:c")),
        ("roomthread:v2:1:a:b", None),
    ] {
        let key = Scope::new(room, thread).unwrap().id();
        assert_eq!(Scope::session_room(&key), Some(room));
        assert!(keys.insert(key));
    }
    assert_ne!(
        statistics::player_id("a:b", "c"),
        statistics::player_id("a", "b:c")
    );
    for broken in [
        "roomthread:v1:cm9vbQ:MTAw",
        "roomthread:v2:1:방:1",
        "roomthread:v2:01:a:b",
        "roomthread:v2:2:a:b",
        "roomthread:v2:1:a:",
    ] {
        assert!(Scope::session_room(broken).is_none());
    }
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

#[test]
fn a_clock_step_back_advances_monotonically_without_freezing_or_reopening_leases() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static BASE: std::sync::OnceLock<StdInstant> = std::sync::OnceLock::new();
    static OFFSET_MS: AtomicU64 = AtomicU64::new(0);
    let _ = BASE.get_or_init(StdInstant::now);
    OFFSET_MS.store(0, Ordering::SeqCst);
    let mono = || *BASE.get().unwrap() + Duration::from_millis(OFFSET_MS.load(Ordering::SeqCst));
    let clock = Clock {
        read: || UNIX_EPOCH + Duration::from_secs(30),
        mono,
        anchor: Arc::default(),
        millis: Arc::default(),
    };
    let mut worker = clock.clone();
    worker.read = || UNIX_EPOCH + Duration::from_secs(20);
    let lease_end = clock.now().unwrap();
    assert_eq!(lease_end, 30_000);
    assert_eq!(worker.now().unwrap(), 30_000);
    OFFSET_MS.store(5_000, Ordering::SeqCst);
    assert_eq!(worker.now().unwrap(), 35_000);
    OFFSET_MS.store(35_000, Ordering::SeqCst);
    assert_eq!(worker.now().unwrap(), 65_000);
    worker.read = || UNIX_EPOCH + Duration::from_secs(80);
    assert_eq!(worker.now().unwrap(), 80_000);
    assert_eq!(clock.now().unwrap(), 80_000);
}

#[tokio::test]
async fn inspect_checks_read_only_databases_and_reports_multi_row_quick_check_as_invalid() {
    let temp = tempfile::tempdir_in("/dev/shm").unwrap();
    let path = temp.path().join("state/game.db");
    let store = Store::create(&path).await.unwrap();
    assert_eq!(Store::inspect(&path).await.unwrap(), Origin::Fresh);
    store.close().await.unwrap();
    let before = std::fs::read(&path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    }
    assert_eq!(Store::inspect(&path).await.unwrap(), Origin::Fresh);
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let corrupt = temp.path().join("state/corrupt.db");
    let bad = Store::create(&corrupt).await.unwrap();
    bad.write(Priority::Normal, |tx, _| {
        tx.execute_batch(
            "PRAGMA ignore_check_constraints = 1;
             CREATE TABLE bad_check(x INT CHECK (x > 0));
             INSERT INTO bad_check VALUES (-1), (-2);
             PRAGMA ignore_check_constraints = 0;
             CREATE TABLE filler(a INT, b TEXT);
             CREATE INDEX idx_filler ON filler(a);",
        )?;
        for i in 0..200_i64 {
            tx.execute(
                "INSERT INTO filler VALUES (?1, ?2)",
                params![i, "x".repeat(200)],
            )?;
        }
        Ok(())
    })
    .await
    .unwrap();
    std::assert_matches!(bad.check().await, Err(Error::InvalidData));
    bad.close().await.unwrap();
    let mut raw = std::fs::read(&corrupt).unwrap();
    let pages = raw.len() / 4096;
    for page in [pages - 2, pages - 1] {
        let offset = page * 4096;
        raw[offset..offset + 12]
            .copy_from_slice(&[0x0d, 0, 0, 0, 5, 0xff, 0xff, 0, 0xff, 0xff, 0xff, 0xff]);
    }
    std::fs::write(&corrupt, raw).unwrap();
    std::assert_matches!(Store::inspect(&corrupt).await, Err(Error::InvalidData));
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
async fn a_store_path_that_cannot_be_inspected_reports_the_cause() {
    let temp = tempfile::tempdir().unwrap();
    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, b"").unwrap();
    let path = blocker.join("game.db");
    assert!(matches!(
        Store::open(&path).await,
        Err(Error::Inspect(error)) if error.kind() == std::io::ErrorKind::NotADirectory
    ));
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
async fn fresh_delivery_after_nonce_commit_survives_a_failed_inbox_write() {
    let (_temp, store) = setup().await;
    let inbox = handler(&store);
    let body = message("redelivery", "/스자 시작");
    store.write(Priority::Normal, |tx, _| {
        tx.execute_batch("CREATE TEMP TRIGGER reject_delivery BEFORE INSERT ON iris_webhook_inbox BEGIN SELECT RAISE(ABORT, 'fixture'); END;")?;
        Ok(())
    }).await.unwrap();
    assert_eq!(
        inbox.handle(signed(&body, "redelivery")).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    store.write(Priority::Normal, |tx,_| {
        tx.execute_batch("DROP TRIGGER reject_delivery")?;
        let state: (i64,i64) = tx.query_one("SELECT (SELECT count(*) FROM iris_nonce),(SELECT count(*) FROM iris_webhook_inbox)",[],|r|Ok((r.get(0)?, r.get(1)?)))?;
        assert_eq!(state,(1,0));
        Ok(())
    }).await.unwrap();
    let mut metrics = String::new();
    store.activity.render(&mut metrics).unwrap();
    assert!(!metrics.contains("twentyq_webhook_last_accepted_timestamp_seconds"));
    for now in [1_800_000_000_007, 1_800_000_010_000] {
        store
            .clock
            .millis
            .store(now, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            inbox.handle(signed(&body, "redelivery")).await,
            StatusCode::OK
        );
        metrics.clear();
        store.activity.render(&mut metrics).unwrap();
        assert!(
            metrics.contains("twentyq_webhook_last_accepted_timestamp_seconds 1800000000.007\n")
        );
    }
    let job = store
        .claim_inbox(Duration::from_secs(30))
        .await
        .unwrap()
        .unwrap();
    store.ignore(job, None).await.unwrap();
    assert!(
        store
            .claim_inbox(Duration::from_secs(30))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn nonce_deadline_fails_before_admission_without_a_late_insert() {
    let (_temp, store) = setup().await;
    let inbox = runtime_handler(&store);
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

#[tokio::test]
async fn fixture_admission_survives_the_runtime_nonce_deadline_under_the_same_writer_lock() {
    let (_dir, store) = setup().await;
    let runtime = runtime_handler(&store);
    let fixture = handler(&store);
    let (started, entered) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let hold = store.write(Priority::Normal, move |_, _| {
        started.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(())
    });
    let submit = async {
        entered.await.unwrap();
        let (fixture_status, runtime_status) = tokio::join!(
            biased;
            fixture.handle(signed(&message("fixture", "/스자"), "fixture")),
            async {
                let status = runtime.handle(signed(&message("runtime", "/스자"), "runtime")).await;
                release.send(()).unwrap();
                status
            },
        );
        assert_eq!(runtime_status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(fixture_status, StatusCode::OK);
    };
    let (result, ()) = tokio::join!(hold, submit);
    result.unwrap();
    store
        .db
        .read(|db| -> Result<(), Error> {
            let counts: (i64, i64) = db.query_one(
                "SELECT (SELECT count(*) FROM iris_nonce), (SELECT count(*) FROM iris_webhook_inbox)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(counts, (1, 1));
            Ok(())
        })
        .await
        .unwrap();
}

pub async fn imported() -> (TempDir, Arc<Store>) {
    let (dir, store) = setup().await;
    store
        .test_execute(include_str!("../../tests/fixtures/legacy_state.sql"))
        .await;
    store.close().await.unwrap();
    let path = dir.path().join("state/game.db");
    let store = Arc::new(Store::open(&path).await.unwrap());
    store
        .clock
        .millis
        .store(1_794_399_140_000, std::sync::atomic::Ordering::Relaxed);
    (dir, store)
}

pub async fn ask_in_room(store: &Arc<Store>, room: &'static str, text: &str) {
    store
        .write(Priority::Normal, move |tx, clock| {
            let now = clock.now()?;
            let secret = json!({"target":"고양이","category":"organism","intro":"동물"});
            tx.execute(
                include_str!("queries/save_round.sql"),
                params![room, secret.to_string(), now + 600_000, now],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    admit_in_room(store, room, text).await;
}

pub async fn admit_in_room(store: &Arc<Store>, room: &str, text: &str) {
    let mut event = message(room, text);
    event["room"] = room.into();
    assert_eq!(
        handler(store).handle(signed(&event, room)).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn queue_counts_follow_committed_changes_and_ignore_rollbacks() {
    let (_dir, store) = setup().await;
    store.write(Priority::Normal, seed_counts).await.unwrap();
    let result: Result<(), Error> = store
        .write(Priority::Normal, |tx, _| {
            tx.execute("DELETE FROM iris_webhook_inbox", [])?;
            tx.execute("UPDATE iris_reply_outbox SET status='accepted'", [])?;
            Err(Error::Stale)
        })
        .await;
    assert_matches!(result, Err(Error::Stale));
    store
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

#[tokio::test]
async fn inflight_batch_commit_past_cutoff_completes_and_blocked_webhook_fails_promptly() {
    struct SlowOp;
    impl batch::Operation for SlowOp {
        type Output = i64;
        fn write_deadline(&self, cutoff: tokio::time::Instant) -> tokio::time::Instant {
            cutoff + Duration::from_secs(2)
        }
        fn apply(
            &self,
            tx: &Transaction<'_>,
            _clock: &Clock,
        ) -> Result<batch::Applied<i64>, Error> {
            std::thread::sleep(Duration::from_millis(120));
            let value = tx.query_row("SELECT 42", [], |row| row.get(0))?;
            Ok(batch::Applied::Pending(value))
        }
    }

    let (_temp, store) = setup().await;
    let batch = batch::Batch::new(&store, Priority::High);
    let cutoff = tokio::time::Instant::now() + Duration::from_millis(30);
    assert_eq!(batch.insert(SlowOp, cutoff).await.unwrap(), 42);

    let inbox = runtime_handler(&store);
    let hold_store = Arc::clone(&store);
    let (entered, started) = std::sync::mpsc::channel::<()>();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let blocker = tokio::spawn(async move {
        hold_store
            .write(Priority::Normal, move |_tx, _| {
                entered.send(()).ok();
                held.recv().ok();
                Ok(())
            })
            .await
            .unwrap();
    });
    tokio::task::spawn_blocking(move || started.recv())
        .await
        .unwrap()
        .unwrap();
    let body = message("blocked-commit", "/스자 시작");
    let status = tokio::time::timeout(
        Duration::from_secs(2),
        inbox.handle(signed(&body, "blocked-commit")),
    )
    .await;
    drop(release);
    assert_eq!(status.ok(), Some(StatusCode::SERVICE_UNAVAILABLE));
    blocker.await.unwrap();
    inbox.close().await;
}

#[tokio::test]
async fn inspect_handles_readonly_dir_uncheckpointed_wal_and_migration_drift() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let ro_dir = temp.path().join("ro");
    let path = ro_dir.join("game.db");
    Store::create(&path).await.unwrap().close().await.unwrap();
    std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let inspected = Store::inspect(&path).await;
    std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(inspected.unwrap(), Origin::Fresh);
    assert!(!ro_dir.join("game.db-shm").exists());

    let wal_path = ro_dir.join("game.db-wal");
    std::fs::write(&wal_path, vec![0x37; 64]).unwrap();
    std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let wal_result = Store::inspect(&path).await;
    std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::assert_matches!(wal_result, Err(Error::WalRecoveryRequired));
    assert_eq!(std::fs::read(&wal_path).unwrap().len(), 64);

    let drifted = temp.path().join("drift/game.db");
    let store = Store::create(&drifted).await.unwrap();
    store
        .write(Priority::Normal, |tx, _| {
            tx.execute(
                "UPDATE sqlitedb_migrations SET name = 'tampered.sql' WHERE version = 1",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    store.close().await.unwrap();
    std::assert_matches!(Store::inspect(&drifted).await, Err(Error::InvalidData));
}

fn seed_counts(tx: &Transaction<'_>, _: &Clock) -> Result<(), Error> {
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
}

#[tokio::test]
async fn stores_that_need_an_earlier_conversion_are_refused_and_left_unmigrated() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    let path = dir.path().join("state/game.db");
    pre_template_store(&path).await;
    std::assert_matches!(Store::open(&path).await.err(), Some(Error::Unconverted));
    std::assert_matches!(Store::inspect(&path).await, Err(Error::Unconverted));
    let applied: i64 = Connection::open(&path)
        .unwrap()
        .query_one("SELECT max(version) FROM sqlitedb_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(applied, 10);
}

#[tokio::test]
async fn unfinished_work_of_a_retired_format_is_refused_until_it_is_settled() {
    for (retired, settled) in [
        (
            "UPDATE twentyq_state_origin SET binary_storage=0",
            "UPDATE twentyq_state_origin SET binary_storage=1",
        ),
        (
            "UPDATE twentyq_state_origin SET scope_keys_checked=0",
            "UPDATE twentyq_state_origin SET scope_keys_checked=1",
        ),
        (
            "INSERT INTO iris_webhook_inbox(scope,message_id,ordering_key,payload,status,available_at,created_at,updated_at,legacy_if)
             VALUES('twentyq',printf('sha256:%064x',1),printf('sha256:%064x',2),'{}','pending',1,1,1,1)",
            "UPDATE iris_webhook_inbox SET status='completed',terminal_at=1",
        ),
        (
            "INSERT INTO game_pending_messages(game,chat_id,user_id,payload,enqueued_at,expires_at)
             VALUES('twentyq','room','u','{}',1,4102444800000)",
            "UPDATE game_pending_messages SET claim_status='dead',claim_attempts=1,terminal_at=1,terminal_reason='exhausted'",
        ),
        (
            "INSERT INTO iris_reply_outbox(scope,message_id,phase,ordinal,room_id,client_request_id,payload,payload_hash,available_at,created_at,updated_at,expires_at)
             VALUES('twentyq','m','reply',0,'room','twentyq:v1:m:reply:0','{\"image\":\"/wAB\"}',printf('%064x',1),1,1,1,4102444800000)",
            "UPDATE iris_reply_outbox SET status='accepted',payload=NULL,room_id=''",
        ),
        (
            "INSERT INTO game_synonyms VALUES('twentyq','별칭','이름',1)",
            "UPDATE twentyq_synonym_keys SET alias_key='별칭',canonical_key='이름'",
        ),
    ] {
        let (dir, store) = setup().await;
        store.test_execute(retired).await;
        store.close().await.unwrap();
        let path = dir.path().join("state/game.db");
        std::assert_matches!(Store::open(&path).await.err(), Some(Error::Unconverted), "{retired}");
        std::assert_matches!(Store::inspect(&path).await, Err(Error::Unconverted), "{retired}");
        Connection::open(&path).unwrap().execute_batch(settled).unwrap();
        Store::open(&path).await.unwrap().close().await.unwrap();
        assert_eq!(Store::inspect(&path).await.unwrap(), Origin::Fresh, "{settled}");
    }
}

#[tokio::test]
async fn new_games_skip_old_receipts_and_retention_does_not_extend_the_cutover() {
    const NOW: i64 = 4_102_444_800_000;
    let (_dir, store) = setup().await;
    store
        .clock
        .millis
        .store(NOW, std::sync::atomic::Ordering::Relaxed);
    store
        .write(Priority::Normal, |tx, _| {
            tx.execute(
                "UPDATE twentyq_state_origin SET legacy_receipts_through=1",
                [],
            )?;
            let applies = |start: i64| {
                tx.query_one(include_str!("queries/legacy_receipts.sql"), [start], |r| {
                    r.get::<_, bool>(0)
                })
            };
            assert!(applies(1)?);
            assert!(!applies(2)?);
            for (id, recorded) in [("old", 1), ("current", NOW)] {
                tx.execute(
                    "INSERT INTO game_completion_stats_events VALUES(?1,'user',?2,?3)",
                    params![id, crate::scope::digest(id.as_bytes()), recorded],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(store.retain_statistics().await.unwrap().deleted, 1);
    store.db.read(|db| -> Result<(), Error> {
        let ok: bool = db.query_one("SELECT legacy_receipts_through IS NULL AND EXISTS (SELECT 1 FROM game_completion_stats_events WHERE session_id='current') FROM twentyq_state_origin", [], |r| r.get(0))?;
        assert!(ok);
        Ok(())
    }).await.unwrap();
}

fn dropped_runtime_objects(db: &Connection) -> Result<Vec<String>, Error> {
    let mut statement = db.prepare(
        "SELECT name FROM sqlite_schema
         WHERE tbl_name IN ('game_runtime_categories', 'game_runtime_scope_owners') ORDER BY name",
    )?;
    let names = statement.query_map([], |row| row.get(0))?;
    Ok(names.collect::<Result<_, _>>()?)
}

#[tokio::test]
async fn the_0017_upgrade_drops_unused_runtime_tables_with_their_index_and_keeps_other_rows() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    let path = dir.path().join("state/game.db");
    let store = Store::connect(&path).await.unwrap();
    store.db.migrate(&MIGRATIONS[..16]).await.unwrap();
    store
        .test_execute(
            "INSERT INTO twentyq_state_origin (singleton, disposition, source_id, recorded_at) VALUES (1, 'fresh', NULL, 1);
             INSERT INTO game_runtime_categories VALUES ('twentyq', 'room', 'organism', 4083955200000, 1);
             INSERT INTO game_runtime_scope_owners VALUES ('stored', 'room', NULL);
             INSERT INTO game_runtime_hint_counts VALUES ('twentyq', 'room', 1, 4083955200000, 1);",
        )
        .await;
    assert_eq!(
        store.db.read(dropped_runtime_objects).await.unwrap(),
        [
            "category_expiration",
            "game_runtime_categories",
            "game_runtime_scope_owners"
        ]
    );
    store.close().await.unwrap();

    let store = Store::open(&path).await.unwrap();
    assert_eq!(
        store.db.read(dropped_runtime_objects).await.unwrap(),
        Vec::<String>::new()
    );
    let kept: (i64, i64, usize) = store
        .db
        .read(|db| -> Result<_, Error> {
            let (version, count) = db.query_one(
                "SELECT (SELECT max(version) FROM sqlitedb_migrations),
                        (SELECT count FROM game_runtime_hint_counts WHERE chat_id = 'room')",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let mut fk = db.prepare("PRAGMA foreign_key_check")?;
            let fk_violations = fk
                .query_map([], |_| Ok(()))?
                .collect::<Result<Vec<()>, _>>()?
                .len();
            Ok((version, count, fk_violations))
        })
        .await
        .unwrap();
    assert_eq!(kept, (17, 1, 0));
    store.close().await.unwrap();
}
