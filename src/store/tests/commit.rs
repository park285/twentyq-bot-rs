use super::{handler, message, setup, signed};
use crate::category::Category;
use crate::command::Participation;
use crate::game::Topic;
use crate::game::round::{Change, Guess};
use crate::store::{
    Claim, CommitOutcome, Error, GameCommit, GameWriter, Incoming, Lifetime, QueueLimits, Store,
    statistics,
};
use crate::turn::{Plan, Reply, Session, Turn};
use http::StatusCode;
use sqlitedb::Priority;
use std::sync::Arc;
use std::time::Duration;

const POLICY: crate::store::FailurePolicy = crate::store::FailurePolicy {
    timeout: Duration::from_secs(5),
    dead_retention: Duration::from_hours(192),
};

fn limits() -> QueueLimits {
    QueueLimits {
        capacity: 5_u32.try_into().unwrap(),
        lifetime: Lifetime::Row,
        ttl: Duration::from_secs(300),
    }
}

async fn claim(store: &Arc<Store>, id: &str, command: &str) -> (Claim, Turn) {
    claim_thread(store, id, command, "100").await
}

async fn claim_thread(store: &Arc<Store>, id: &str, command: &str, thread: &str) -> (Claim, Turn) {
    let mut event = message(id, command);
    event["threadId"] = thread.into();
    let inbox = handler(store);
    assert_eq!(inbox.handle(signed(&event, id)).await, StatusCode::OK);
    let job = store
        .claim_inbox(Duration::from_secs(30))
        .await
        .unwrap()
        .unwrap();
    let Incoming::Command(turn) = job.decode("/스자").unwrap() else {
        panic!()
    };
    (job, turn)
}

fn start() -> Plan {
    let mut plan = Plan::new(
        Change::Start(Topic {
            name: "고양이".to_owned(),
            category: Category::Organism,
            details: serde_json::Map::new(),
        }),
        vec![Reply::Text("준비 완료!".to_owned())],
    );
    plan.mutation.participation = Participation::Register;
    plan
}

#[tokio::test]
async fn stats_keep_legacy_rows_and_distinguish_colons() {
    let (_temp, store) = setup().await;
    store
        .write(Priority::Normal, |tx, _| {
            let sql = include_str!("../queries/start_stats.sql");
            tx.execute(sql, ("a:b:c", "a:b", "c", NOW))?;
            for (room, user) in [("a:b", "c"), ("a", "b:c")] {
                tx.execute(sql, (statistics::player_id(room, user), room, user, NOW))?;
            }
            assert_eq!(
                tx.query_one(
                    "SELECT total_games_started FROM user_stats WHERE id='a:b:c'",
                    [],
                    |r| r.get::<_, i32>(0)
                )?,
                2
            );
            assert_eq!(
                tx.query_one(
                    "SELECT total_games_started FROM user_stats WHERE chat_id='a'",
                    [],
                    |r| r.get::<_, i32>(0)
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn contention_after_model_reservation_retries_only_the_prepared_settlement() {
    let (_temp, store, game) = winning().await;
    store.begin_model(&game.claim).await.unwrap();
    let scope = game.turn.scope.id();
    let (held, entered) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let holder = store.write(Priority::Normal, move |_, _| {
        held.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(())
    });
    let settle = async {
        entered.await.unwrap();
        let writer = GameWriter::new(&store);
        let policy = crate::store::FailurePolicy {
            timeout: Duration::from_millis(200),
            ..POLICY
        };
        let unlock = async {
            tokio::time::sleep(Duration::from_millis(250)).await;
            release.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(writer.commit(game, limits(), policy), unlock);
        std::assert_matches!(result, Ok(CommitOutcome::Applied));
    };
    let (result, ()) = tokio::join!(holder, settle);
    result.unwrap();
    assert_win(&store, scope).await;
}

#[tokio::test]
async fn interrupted_settlement_reads_preserve_the_deadline_and_model_reservation() {
    let (_temp, store, game) = winning().await;
    store.begin_model(&game.claim).await.unwrap();
    store
        .test_execute(
            "CREATE TEMP VIEW game_runtime_sessions AS
             SELECT s.* FROM main.game_runtime_sessions s
             WHERE (WITH RECURSIVE work(n) AS
                   (VALUES(1) UNION ALL SELECT n + 1 FROM work WHERE n < 100000000)
                   SELECT max(n) FROM work) > 0",
        )
        .await;
    let policy = crate::store::FailurePolicy {
        timeout: Duration::from_millis(100),
        ..POLICY
    };
    let failure = GameWriter::new(&store)
        .commit(game, limits(), policy)
        .await
        .unwrap_err();
    assert!(failure.is_contention(), "{failure:?}");
    store.advance_replay_clock();
    let recovered = store
        .claim_inbox(Duration::from_secs(30))
        .await
        .unwrap()
        .unwrap();
    assert!(recovered.model_started());
    std::assert_matches!(store.begin_model(&recovered).await, Err(Error::Fenced));
}

#[tokio::test]
async fn automatic_rollback_preserves_the_first_sqlite_failure() {
    let (_temp, store) = setup().await;
    let (claim, turn) = claim(&store, "rollback", "/스자 시작").await;
    store.write(Priority::Normal, |tx,_| {
        tx.execute_batch("CREATE TEMP TRIGGER abort_transaction BEFORE INSERT ON game_runtime_players BEGIN SELECT RAISE(ROLLBACK, 'fixture'); END;")?;
        Ok(())
    }).await.unwrap();
    let result = GameWriter::new(&store)
        .commit(
            GameCommit {
                claim,
                turn,
                session: Session::Absent,
                plan: start(),
            },
            limits(),
            POLICY,
        )
        .await;
    std::assert_matches!(result, Err(Error::Sql(error)) if error.sqlite_error().unwrap().extended_code.get() == sqlitedb::rusqlite::ffi::SQLITE_CONSTRAINT_TRIGGER);
    assert!(
        store
            .round("roomthread:v2:4:room:100".into(), "user".into())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn unable_to_stage_reply_rolls_back_game_player_and_inbox_settlement() {
    let (_temp, store) = setup().await;
    let (job, turn) = claim(&store, "start", "/스자 시작").await;
    store
        .write(Priority::Normal, |tx, _| {
            tx.execute_batch(
                "CREATE TEMP TRIGGER stop_reply BEFORE INSERT ON iris_reply_outbox
            BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let result = GameWriter::new(&store)
        .commit(
            GameCommit {
                claim: job,
                turn,
                session: Session::Absent,
                plan: start(),
            },
            limits(),
            POLICY,
        )
        .await;
    assert!(matches!(result, Err(Error::Sql(_))));
    store.db.read(|db| -> Result<(), Error> {
        let unchanged: bool = db.query_row("SELECT NOT EXISTS (SELECT 1 FROM game_runtime_sessions)
            AND NOT EXISTS (SELECT 1 FROM game_runtime_players) AND NOT EXISTS (SELECT 1 FROM user_stats)
            AND NOT EXISTS (SELECT 1 FROM iris_reply_outbox)
            AND EXISTS (SELECT 1 FROM iris_webhook_inbox WHERE status='processing' AND payload <> '{}')", [], |r| r.get(0))?;
        assert!(unchanged);
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn a_failed_thread_rolls_back_only_its_own_work_in_a_group_commit() {
    let (_temp, store) = setup().await;
    let writer = GameWriter::new(&store);
    let game = async |id, thread| {
        let (claim, turn) = claim_thread(&store, id, "/스자 시작", thread).await;
        GameCommit {
            claim,
            turn,
            session: Session::Absent,
            plan: start(),
        }
    };
    let bad = game("fail", "100").await;
    let good = game("good", "200").await;
    store
        .write(Priority::Normal, |tx, _| {
            tx.execute_batch(
                "CREATE TEMP TRIGGER stop_one BEFORE INSERT ON iris_reply_outbox
            WHEN NEW.message_id = 'fail' BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let (failed, applied) = tokio::join!(
        writer.commit(bad, limits(), POLICY),
        writer.commit(good, limits(), POLICY),
    );
    assert!(matches!(failed, Err(Error::Sql(_))));
    assert_eq!(applied.unwrap(), CommitOutcome::Applied);
    store.db.read(|db| -> Result<(), Error> {
        let isolated: bool = db.query_one("SELECT
            (SELECT count(*) FROM game_runtime_sessions) = 1
            AND (SELECT total_games_started FROM user_stats) = 1
            AND (SELECT count(*) FROM scope_leases) = 1
            AND EXISTS (SELECT 1 FROM iris_reply_outbox WHERE message_id='good' AND payload ->> 'threadId'='200')
            AND NOT EXISTS (SELECT 1 FROM iris_reply_outbox WHERE message_id='fail')
            AND EXISTS (SELECT 1 FROM iris_webhook_inbox WHERE status='processing' AND payload ->> 'messageId'='fail')",
            [], |r| r.get(0))?;
        assert!(isolated);
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn completed_game_joins_stats_at_room_and_keeps_identity_per_thread() {
    let (_temp, store, game) = winning().await;
    let scope = game.turn.scope.id();
    assert_eq!(
        GameWriter::new(&store)
            .commit(game, limits(), POLICY)
            .await
            .unwrap(),
        CommitOutcome::Applied
    );
    assert!(
        store
            .round(scope.clone(), "user".into())
            .await
            .unwrap()
            .is_none()
    );
    assert_win(&store, scope).await;
}

const NOW: i64 = 1_800_000_000_120;
const SESSION_ID: &str =
    "completion:msg:1d7ab464f1cf4f6f47ec6bcf42c9419cfa9abdf657fe47e211a8edb15afa2095";
const RECEIPT: &str = "868a84162b1a75e83351d1210bcea4f45f173504f0896846e88b3bbc5224341a";
const SESSION_HASH: &str = "41b1c47bcd019b89790d6dc841a47aeea99ef1b5c35af1feca2a167f439794ce";
const LOGS_HASH: &str = "0f7bdf94e81867c3d9b71a3bdb1eacdec459763004817da9f99da03e5c1353af";

async fn winning() -> (tempfile::TempDir, Arc<Store>, GameCommit) {
    let (temp, store) = setup().await;
    store
        .clock
        .millis
        .store(NOW, std::sync::atomic::Ordering::Relaxed);
    let (job, turn) = claim(&store, "start", "/스자 시작").await;
    let scope = turn.scope.id();
    GameWriter::new(&store)
        .commit(
            GameCommit {
                claim: job,
                turn,
                session: Session::Absent,
                plan: start(),
            },
            limits(),
            POLICY,
        )
        .await
        .unwrap();
    let round = store
        .round(scope.clone(), "user".into())
        .await
        .unwrap()
        .unwrap();
    let (job, turn) = claim(&store, "win", "/스자 정답 고양이").await;
    let plan = win(crate::message_templates::sample()
        .round(&round)
        .success()
        .unwrap());
    (
        temp,
        store,
        GameCommit {
            claim: job,
            turn,
            session: Session::Active(Box::new(round)),
            plan,
        },
    )
}

fn win(response: String) -> Plan {
    let mut plan = Plan::new(
        Change::Guess {
            text: "고양이".to_owned(),
            result: Guess::Exact,
        },
        vec![Reply::Text(response)],
    );
    plan.mutation.participation = Participation::Register;
    plan
}

async fn assert_win(store: &Store, scope: String) {
    store.db.read(move |conn| -> Result<(), Error> {
        let (started, completed, best): (i64, i64, String) = conn.query_one(
            "SELECT total_games_started, total_games_completed, best_score_target FROM user_stats WHERE chat_id = 'room'", [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        assert_eq!((started, completed, best.as_str()), (1, 1, "고양이"));
        let raw: String = conn.query_one("SELECT payload FROM iris_reply_outbox WHERE client_request_id='twentyq:v1:win:reply:0'", [], |row| row.get(0))?;
        let reply: serde_json::Value = jsonv::from_str(&raw).unwrap();
        assert_eq!(reply["threadId"], "100");
        assert_eq!(reply["chatId"], "room");
        assert!(reply["text"].as_str().unwrap().contains("고양이"));
        let receipts: i64 = conn.query_one("SELECT count(*) FROM game_sessions s
          JOIN game_completion_analytics_events a USING(session_id)
          JOIN game_completion_stats_events u USING(session_id)
          JOIN game_logs l USING(session_id, user_id) WHERE s.chat_id='room' AND l.chat_id='room'", [], |r| r.get(0))?;
        assert_eq!(receipts, 1);
        let topics: i64 = conn.query_one("SELECT count(*) FROM game_runtime_topic_history WHERE chat_id=?1", [scope], |r| r.get(0))?;
        assert_eq!(topics, 2);
        Ok(())
    }).await.unwrap();
}

fn duplicate_completion(
    tx: &sqlitedb::rusqlite::Transaction<'_>,
    game: &GameCommit,
) -> Result<(), Error> {
    let finish = statistics::Finish {
        turn: &game.turn,
        round: game.session.round().unwrap(),
        correct: true,
        capture: true,
        now: NOW,
    };
    statistics::complete(tx, finish)?;
    statistics::complete(tx, finish)?;
    let copies: i64 = tx.query_one("SELECT count(*) FROM game_replay_transcripts", [], |r| {
        r.get(0)
    })?;
    assert_eq!(copies, 1);
    tx.execute("DELETE FROM game_sessions", [])?;
    tx.execute("DELETE FROM game_logs", [])?;
    statistics::complete(tx, finish)?;
    assert!(
        !tx.prepare("SELECT 1 FROM game_replay_transcripts")?
            .exists([])?
    );
    Ok(())
}

#[tokio::test]
async fn replay_keeps_one_receipt_and_preserves_unrelated_json() {
    let (_temp, store, game) = winning().await;
    let scope = game.turn.scope.id();
    let game =
        store
            .write(Priority::Normal, move |tx, _| {
                tx.execute("UPDATE user_stats SET category_stats_json = ?1",
            [r#"{"ORGANISM":{"unknown":true},"FOOD":{"precise":90071992547409931234.788}}"#])?;
                duplicate_completion(tx, &game)?;
                Ok(game)
            })
            .await
            .unwrap();
    assert_eq!(
        GameWriter::new(&store)
            .commit(game, limits(), POLICY)
            .await
            .unwrap(),
        CommitOutcome::Applied
    );
    assert_win(&store, scope).await;
    store.db.read(|db|-> Result<(),Error>{
        let receipts:i64 = db.query_one("SELECT count(*) FROM game_completion_analytics_events JOIN game_completion_stats_events USING(session_id) WHERE session_id<>?1",[SESSION_ID],|r|r.get(0))?;
        assert_eq!(receipts, 1);
        let preserved: bool = db.query_one("SELECT category_stats_json ->> '$.ORGANISM.gamesCompleted'=1
            AND category_stats_json -> '$.ORGANISM.unknown'='true'
            AND category_stats_json -> '$.FOOD.precise'='90071992547409931234.788'
            FROM user_stats",[],|r|r.get(0))?;
        assert!(preserved);
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn an_existing_go_completion_is_verified_without_scoring_again() {
    let (_temp, store, game) = winning().await;
    store
        .write(Priority::Normal, move |tx, _| {
            tx.execute(
                "UPDATE twentyq_state_origin SET legacy_receipts_through=?1",
                [NOW],
            )?;
            tx.execute(
                "INSERT INTO game_completion_stats_events VALUES (?1,'user',?2,?3)",
                sqlitedb::rusqlite::params![SESSION_ID, RECEIPT, NOW],
            )?;
            tx.execute(
                "INSERT INTO game_completion_analytics_events VALUES (?1,?2,?3,?4)",
                sqlitedb::rusqlite::params![SESSION_ID, SESSION_HASH, LOGS_HASH, NOW],
            )?;
            tx.execute("UPDATE user_stats SET total_games_completed=1", [])?;
            let finish = statistics::Finish {
                turn: &game.turn,
                round: game.session.round().unwrap(),
                correct: true,
                capture: true,
                now: NOW,
            };
            statistics::complete(tx, finish)?;
            assert_eq!(
                tx.query_one("SELECT total_games_completed FROM user_stats", [], |r| r
                    .get::<_, i64>(0))?,
                1
            );
            assert_eq!(
                tx.query_one(
                    "SELECT count(*) FROM game_completion_stats_events",
                    [],
                    |r| r.get::<_, i64>(0)
                )?,
                1
            );
            assert_eq!(
                tx.query_one(
                    "SELECT count(*) FROM game_completion_analytics_events",
                    [],
                    |r| r.get::<_, i64>(0)
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn conflicting_score_or_analytics_rolls_back_the_game_and_quarantines_only_the_claim() {
    for prior in [
        "INSERT INTO game_completion_stats_events VALUES (?1,'user',lower(hex(zeroblob(32))),?2)",
        "INSERT INTO game_completion_analytics_events VALUES (?1,lower(hex(zeroblob(32))),?3,?2)",
        "INSERT INTO game_completion_analytics_events VALUES (?1,?4,lower(hex(zeroblob(32))),?2)",
    ] {
        let (_temp, store, game) = winning().await;
        store
            .write(Priority::Normal, move |tx, _| {
                tx.execute(
                    "UPDATE twentyq_state_origin SET legacy_receipts_through=?1",
                    [NOW],
                )?;
                let mut stmt = tx.prepare(prior)?;
                let values: &[&dyn sqlitedb::rusqlite::ToSql] =
                    &[&SESSION_ID, &NOW, &LOGS_HASH, &SESSION_HASH];
                stmt.execute(&values[..stmt.parameter_count()])?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(
            GameWriter::new(&store)
                .commit(game, limits(), POLICY)
                .await
                .unwrap(),
            CommitOutcome::Conflict
        );
        assert_rolled_back(&store).await;
    }
}

async fn assert_rolled_back(store: &Store) {
    store.db.read(|db|-> Result<(),Error>{
        let intact:bool=db.query_one("SELECT
            EXISTS (SELECT 1 FROM game_runtime_sessions)
            AND EXISTS (SELECT 1 FROM user_stats WHERE total_games_completed=0)
            AND NOT EXISTS (SELECT 1 FROM game_sessions)
            AND NOT EXISTS (SELECT 1 FROM game_logs)
            AND NOT EXISTS (SELECT 1 FROM user_nickname_map)
            AND NOT EXISTS (SELECT 1 FROM game_rate_limits)
            AND NOT EXISTS (SELECT 1 FROM game_runtime_topic_history)
            AND NOT EXISTS (SELECT 1 FROM scope_leases)
            AND NOT EXISTS (SELECT 1 FROM iris_reply_outbox WHERE message_id='win')
            AND EXISTS (SELECT 1 FROM iris_webhook_inbox WHERE status='manual_review'
                AND terminal_reason='completion_payload_conflict' AND payload ->> 'messageId'='win')",[],|r|r.get(0))?;
        assert!(intact);
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn an_expiring_vote_only_invalidates_vote_dependent_changes() {
    for vote in [false, true] {
        let (_temp, store, mut game) = winning().await;
        let Session::Active(round) = &mut game.session else {
            panic!()
        };
        round.ballot = Some(crate::game::round::Ballot {
            initiator: "user".into(),
            eligible_players: vec!["user".into(), "other".into()],
            approvals: vec!["user".into()],
            created_at: NOW - 120_000,
        });
        if vote {
            game.plan = Plan::new(
                Change::Surrender,
                vec![Reply::Text(
                    crate::message_templates::sample()
                        .round(round)
                        .surrender()
                        .unwrap(),
                )],
            );
        }
        let result = GameWriter::new(&store).commit(game, limits(), POLICY).await;
        if vote {
            assert!(matches!(result, Err(Error::Stale)));
        } else {
            assert_eq!(result.unwrap(), CommitOutcome::Applied);
        }
    }
}

#[tokio::test]
async fn completing_a_game_cannot_overflow_imported_aliases_or_the_player_total() {
    for (games, raw) in [
        (0, r#"{"생물":{"gamesCompleted":4294967295}}"#),
        (u32::MAX, "{}"),
    ] {
        let (_temp, store, game) = winning().await;
        store.write(Priority::Normal, move |tx, _| {
            tx.execute(
                "UPDATE user_stats SET total_games_started = ?1, total_games_completed = ?1, category_stats_json = ?2",
                sqlitedb::rusqlite::params![games, raw],
            )?;
            Ok(())
        }).await.unwrap();
        store.check().await.unwrap();
        let result = GameWriter::new(&store)
            .commit(game, limits(), POLICY)
            .await
            .unwrap();
        assert_eq!(result, CommitOutcome::Conflict);
        store.check().await.unwrap();
        store
            .db
            .read(move |db| -> Result<(), Error> {
                let stored: (u32, String) = db.query_one(
                    "SELECT total_games_completed, category_stats_json FROM user_stats",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                assert_eq!(stored, (games, raw.to_owned()));
                assert_eq!(
                    db.query_one("SELECT count(*) FROM game_sessions", [], |r| r
                        .get::<_, u32>(0))?,
                    0
                );
                Ok(())
            })
            .await
            .unwrap();
    }
}

async fn seed_fenced_conflict(store: &Store) {
    store
        .write(Priority::Normal, |tx, _| {
            tx.execute(
                "INSERT INTO user_stats(id,chat_id,user_id,total_games_started,total_games_completed,total_surrenders,total_questions_asked,total_hints_used,total_wrong_guesses,category_stats_json,created_at,updated_at)
                 VALUES ('dup','room','other',1,0,0,0,0,0,'{}',1,1)",
                [],
            )?;
            tx.execute(
                "UPDATE iris_webhook_inbox SET lease_until = 1 WHERE status = 'processing' AND payload ->> 'messageId' = 'bad'",
                [],
            )?;
            tx.execute_batch(
                "CREATE TEMP TRIGGER clash_bad BEFORE INSERT ON game_runtime_players
                 WHEN NEW.chat_id = 'roomthread:v2:4:room:100'
                 BEGIN
                     INSERT INTO user_stats(id,chat_id,user_id,total_games_started,total_games_completed,total_surrenders,total_questions_asked,total_hints_used,total_wrong_guesses,category_stats_json,created_at,updated_at)
                     VALUES ('dup','room','other',1,0,0,0,0,0,'{}',1,1);
                 END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn fenced_row_constraint_conflict_does_not_roll_back_sibling_threads_in_group_commit() {
    let (_temp, store) = setup().await;
    store
        .clock
        .millis
        .store(NOW, std::sync::atomic::Ordering::Relaxed);
    let writer = GameWriter::new(&store);
    let (bad_claim, bad_turn) = claim_thread(&store, "bad", "/스자 시작", "100").await;
    let (good_claim, good_turn) = claim_thread(&store, "good", "/스자 시작", "200").await;
    seed_fenced_conflict(&store).await;
    let bad = GameCommit {
        claim: bad_claim,
        turn: bad_turn,
        session: Session::Absent,
        plan: start(),
    };
    let good = GameCommit {
        claim: good_claim,
        turn: good_turn,
        session: Session::Absent,
        plan: start(),
    };
    let (left, right) = tokio::join!(
        writer.commit(bad, limits(), POLICY),
        writer.commit(good, limits(), POLICY),
    );
    assert!(matches!(left, Err(Error::Fenced)));
    assert_eq!(right.unwrap(), CommitOutcome::Applied);
    assert!(
        store
            .round("roomthread:v2:4:room:200".into(), "user".into())
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .round("roomthread:v2:4:room:100".into(), "user".into())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn an_unknown_group_commit_does_not_replace_a_rolled_back_games_failure() {
    let (_temp, store) = setup().await;
    store
        .clock
        .millis
        .store(NOW, std::sync::atomic::Ordering::Relaxed);
    let game = async |id, thread| {
        let (claim, turn) = claim_thread(&store, id, "/스자 시작", thread).await;
        GameCommit {
            claim,
            turn,
            session: Session::Absent,
            plan: start(),
        }
    };
    let bad = game("bad", "100").await;
    let good = game("good", "200").await;
    let review = game("bad-final", "300").await;
    store.begin_model(&good.claim).await.unwrap();
    store.begin_model(&bad.claim).await.unwrap();
    insert_existing_reply(&store, "twentyq:v1:other:reply:0").await;
    store
        .test_execute(
            "CREATE TEMP TABLE parent(id INTEGER PRIMARY KEY) STRICT;
             CREATE TEMP TABLE child(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED) STRICT;
             CREATE TEMP TABLE group_start AS SELECT total_changes() AS writes;
             CREATE TEMP TRIGGER first_game_once BEFORE INSERT ON game_runtime_sessions
             WHEN NEW.chat_id = 'roomthread:v2:4:room:200'
                  AND total_changes() <> (SELECT writes FROM group_start)
             BEGIN SELECT RAISE(ABORT, 'first game was already applied'); END;
             CREATE TEMP TRIGGER fence_middle AFTER INSERT ON game_runtime_players
             WHEN NEW.chat_id = 'roomthread:v2:4:room:100'
                  AND EXISTS (SELECT 1 FROM iris_reply_outbox WHERE message_id = 'good')
                  AND EXISTS (SELECT 1 FROM iris_webhook_inbox WHERE status = 'processing'
                              AND payload ->> 'messageId' = 'bad-final')
             BEGIN
                 UPDATE iris_webhook_inbox SET lease_until = 1
                 WHERE status = 'processing' AND payload ->> 'messageId' = 'bad';
             END;
             CREATE TEMP TRIGGER fail_group_commit AFTER UPDATE OF status ON iris_webhook_inbox
             WHEN NEW.status = 'manual_review' AND NEW.payload ->> 'messageId' = 'bad-final'
                  AND EXISTS (SELECT 1 FROM iris_reply_outbox WHERE message_id = 'good')
                  AND EXISTS (SELECT 1 FROM iris_webhook_inbox AS i JOIN scope_leases AS s
                              ON s.ordering_key = i.ordering_key AND s.token = i.claim_token
                              WHERE i.status = 'processing' AND i.payload ->> 'messageId' = 'bad'
                                AND i.model_started = 1 AND i.lease_until > NEW.updated_at
                                AND s.expires_at > NEW.updated_at)
                  AND NOT EXISTS (SELECT 1 FROM iris_reply_outbox WHERE message_id = 'bad')
                  AND NOT EXISTS (SELECT 1 FROM game_runtime_sessions WHERE chat_id = 'roomthread:v2:4:room:100')
                  AND NOT EXISTS (SELECT 1 FROM game_runtime_players WHERE chat_id = 'roomthread:v2:4:room:100')
             BEGIN INSERT INTO child VALUES (1); END;",
        )
        .await;
    let writer = GameWriter::new(&store);
    let (pending, rolled_back, quarantined) = tokio::join!(
        biased;
        writer.commit(good, limits(), POLICY),
        writer.commit(bad, limits(), POLICY),
        writer.commit(review, limits(), POLICY),
    );
    std::assert_matches!(rolled_back, Err(Error::Fenced));
    for failure in [pending.unwrap_err(), quarantined.unwrap_err()] {
        assert!(failure.commit_unknown(), "{failure:?}");
        let cause = match &failure {
            Error::Shared(error) => error.as_ref(),
            other => other,
        };
        std::assert_matches!(cause, Error::CommitUnknown(error)
            if error.sqlite_error().unwrap().extended_code.get() == sqlitedb::rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY);
    }
    store
        .db
        .read(|db| -> Result<(), Error> {
            let empty: bool = db.query_one(
                "SELECT NOT EXISTS(SELECT 1 FROM game_runtime_sessions)
                    AND NOT EXISTS(SELECT 1 FROM user_stats)
                    AND (SELECT count(*) FROM iris_reply_outbox) = 1
                    AND EXISTS(SELECT 1 FROM iris_reply_outbox WHERE message_id = 'bad-final'
                               AND status = 'accepted' AND payload_divergence_seen = 0)
                    AND (SELECT count(*) FROM iris_webhook_inbox AS i JOIN scope_leases AS s
                         ON s.ordering_key = i.ordering_key AND s.token = i.claim_token
                         WHERE i.status = 'processing' AND i.lease_until > ?1 AND s.expires_at > ?1) = 3
                    AND (SELECT count(*) FROM iris_webhook_inbox WHERE model_started = 1
                         AND payload ->> 'messageId' IN ('good', 'bad')) = 2",
                [NOW],
                |row| row.get(0),
            )?;
            assert!(empty);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_foreign_final_reply_quarantines_only_its_game_in_a_group_commit() {
    conflicting_final_reply("twentyq:v1:other:reply:0", "inconsistent_identity").await;
}

#[tokio::test]
async fn a_divergent_final_reply_rolls_back_the_game_even_when_the_request_id_matches() {
    conflicting_final_reply(
        "twentyq:v1:bad-final:reply:0",
        "completion_payload_conflict",
    )
    .await;
}

async fn conflicting_final_reply(request: &'static str, reason: &'static str) {
    let (_temp, store) = setup().await;
    let game = async |id, thread| {
        let (claim, turn) = claim_thread(&store, id, "/스자 시작", thread).await;
        GameCommit {
            claim,
            turn,
            session: Session::Absent,
            plan: start(),
        }
    };
    let bad = game("bad-final", "100").await;
    let good = game("good-final", "200").await;
    insert_existing_reply(&store, request).await;
    let writer = GameWriter::new(&store);
    let (failed, applied) = tokio::join!(
        writer.commit(bad, limits(), POLICY),
        writer.commit(good, limits(), POLICY),
    );
    assert_eq!(
        (failed.unwrap(), applied.unwrap()),
        (CommitOutcome::Conflict, CommitOutcome::Applied)
    );
    check_isolation(&store, request, reason).await;
}

async fn check_isolation(store: &Store, request: &'static str, reason: &'static str) {
    store.db.read(move |db| -> Result<(), Error> {
        let isolated: bool = db.query_one("SELECT
            (SELECT count(*) FROM game_runtime_sessions) = 1
            AND (SELECT total_games_started FROM user_stats) = 1
            AND NOT EXISTS (SELECT 1 FROM scope_leases)
            AND EXISTS (SELECT 1 FROM iris_reply_outbox WHERE message_id='good-final' AND payload ->> 'threadId'='200')
            AND EXISTS (SELECT 1 FROM iris_reply_outbox WHERE message_id='bad-final' AND status='accepted'
                AND client_request_id=?1 AND payload_divergence_seen=0)
            AND EXISTS (SELECT 1 FROM iris_webhook_inbox WHERE status='manual_review' AND terminal_reason=?2
                AND payload ->> 'messageId'='bad-final')",
            [request, reason], |r| r.get(0))?;
        assert!(isolated);
        Ok(())
    }).await.unwrap();
    assert!(
        store
            .claim_inbox(Duration::from_secs(30))
            .await
            .unwrap()
            .is_none()
    );
}

async fn insert_existing_reply(store: &Store, request: &'static str) {
    store.write(Priority::Normal, move |tx, _| {
        tx.execute("INSERT INTO iris_reply_outbox(scope,message_id,phase,ordinal,room_id,
        client_request_id,payload_hash,status,available_at,created_at,updated_at,expires_at)
        VALUES('twentyq','bad-final','reply',0,'',?1,printf('%064x',42),'accepted',1,1,1,9999999999999)", [request])?;
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn a_failed_final_reply_rolls_back_the_new_transcript_with_its_game() {
    let (_temp, store, game) = winning().await;
    store
        .test_execute(
            "CREATE TEMP TRIGGER reject_win BEFORE INSERT ON iris_reply_outbox
        WHEN NEW.message_id = 'win' AND EXISTS(SELECT 1 FROM game_replay_transcripts)
        BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
        )
        .await;
    let committed = GameWriter::new(&store)
        .with_capture(true, None)
        .commit(game, limits(), POLICY)
        .await;
    std::assert_matches!(committed, Err(Error::Sql(_)));
    store.db.read(|db| -> Result<(), Error> {
        assert!(db.query_one("SELECT
            EXISTS(SELECT 1 FROM game_runtime_sessions)
            AND NOT EXISTS(SELECT 1 FROM game_sessions)
            AND NOT EXISTS(SELECT 1 FROM game_replay_transcripts)
            AND NOT EXISTS(SELECT 1 FROM game_completion_analytics_events)
            AND NOT EXISTS(SELECT 1 FROM game_completion_stats_events)
            AND EXISTS(SELECT 1 FROM iris_webhook_inbox WHERE payload ->> 'messageId'='win' AND status='processing')",
            [], |r| r.get::<_,bool>(0))?);
        Ok(())
    }).await.unwrap();
}
