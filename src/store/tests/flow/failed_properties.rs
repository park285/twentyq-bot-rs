use super::*;
mod playback;
use crate::store::{ExportError, ReplayExport};
use crate::test_http::{read_request, serve_json};
use std::os::unix::fs::PermissionsExt;

async fn timeout_request(listener: &TcpListener) -> Value {
    let (mut socket, _) = listener.accept().await.unwrap();
    let (_, data) = read_request(&mut socket).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(3100)).await;
    tokio::time::resume();
    let mut byte = [0_u8; 1];
    let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut byte).await;
    data
}

async fn ask(
    store: &Arc<Store>,
    game: &Bot,
    primary: &TcpListener,
    id: &str,
    code: u16,
    body: &str,
) {
    admit(store, id, "/스자 아시아에 있어?", "a").await;
    let (result, _) = tokio::join!(
        game.inbox_once(budget()),
        serve_json(primary, code, "application/json", body)
    );
    assert_eq!(result.unwrap(), Progress::Completed);
}

async fn time_out_review(game: &Bot, primary: &TcpListener, reviewer: &TcpListener, weak: &Value) {
    let body = weak.to_string();
    let (result, (_, request), review) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(
            game.inbox_once(budget()),
            serve_json(primary, 200, "application/json", &body),
            timeout_request(reviewer)
        )
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap(), Progress::Completed);
    assert_eq!(request["input"], review["contents"][0]["parts"][0]["text"]);
}

#[tokio::test]
async fn failed_properties_preserve_review_evidence_without_advancing_the_game() {
    let (dir, store) = setup().await;
    let (game, primary, reviewer) = review_bot_with_capture(&store, true).await;
    local(&store, &game, "start", "/스자 시작 장소", "a").await;
    ask(
        &store,
        &game,
        &primary,
        "prior",
        200,
        &property("no", 0.98).to_string(),
    )
    .await;
    let question = "/스자 한국에도 있어?";
    admit(&store, "timeout-review", question, "guest-private").await;
    let weak = property("no", 0.56);
    time_out_review(&game, &primary, &reviewer, &weak).await;
    assert!(
        reply(&store, "timeout-review", "reply")
            .await
            .contains("시간이 초과")
    );
    admit(&store, "timeout-review", question, "guest-private").await;
    assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
    let round = store
        .round(SCOPE.into(), "a".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(round.questions.len(), 1);
    assert_eq!(round.players.len(), 1);
    let mut metrics = String::new();
    game.write_metrics(&mut metrics).unwrap();
    assert!(metrics.contains("twentyq_decisions_requests_total 2\n"));
    assert!(metrics.contains("twentyq_review_requests_total 1\n"));
    local(
        &store,
        &game,
        "win",
        &format!("/스자 정답 {}", round.topic.name),
        "a",
    )
    .await;
    store.close().await.unwrap();
    check_review_exports(dir.path(), &weak);
}

fn check_review_exports(dir: &std::path::Path, weak: &Value) {
    let db = dir.join("state/game.db");
    let replay = dir.join("game.jsonl");
    assert_eq!(
        ReplayExport::Transcripts.write(&db, &replay).unwrap(),
        (1, 0)
    );
    let completed: Value = jsonv::from_str(&std::fs::read_to_string(replay).unwrap()).unwrap();
    assert_eq!(
        completed["players"],
        json!([{"questions":1,"wrong":0,"won":true}])
    );
    assert_eq!(
        completed["transcript_v1"]["questions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let row = read_failure(dir);
    assert_eq!(
        row,
        json!({
            "category":"place","topic_sha256":completed["topic_sha256"],"question":"한국에도 있어?",
            "chain":false,"history":[["아시아에 있어?", "아니오"]],"after":1,
            "failure_v1":{"stage":"review","cause":"timeout","trace":{
                "model":crate::decisions::MODEL,"scope_min":0.8,"answer_min":0.7,
                "review_model":"gemini-helium","answers":weak["answers"]
            }}
        })
    );
}

fn read_failure(dir: &std::path::Path) -> Value {
    let db = dir.join("state/game.db");
    let export = dir.join("failures.jsonl");
    assert_eq!(ReplayExport::Failures.write(&db, &export).unwrap(), (1, 0));
    let content = std::fs::read_to_string(&export).unwrap();
    assert_eq!(
        std::fs::metadata(&export).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(ReplayExport::Failures.write(&db, &export).is_err());
    assert_eq!(std::fs::read_to_string(export).unwrap(), content);
    jsonv::from_str(&content).unwrap()
}

#[tokio::test]
async fn failed_properties_export_primary_errors_before_game_completion_without_raw_payloads() {
    let (dir, store) = setup().await;
    let (game, primary, _) = review_bot_with_capture(&store, true).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    ask(
        &store,
        &game,
        &primary,
        "service",
        503,
        "private upstream detail",
    )
    .await;
    assert!(
        reply(&store, "service", "reply")
            .await
            .contains("오류가 발생")
    );
    admit(&store, "timeout-primary", "/스자 유럽에도 있니?", "b").await;
    let (result, _) = tokio::join!(game.inbox_once(budget()), timeout_request(&primary));
    assert_eq!(result.unwrap(), Progress::Completed);
    assert!(
        reply(&store, "timeout-primary", "reply")
            .await
            .contains("시간이 초과")
    );
    verify_unchanged_round(&store).await;
    store.close().await.unwrap();
    let export = dir.path().join("failures.jsonl");
    assert_eq!(
        ReplayExport::Failures
            .write(&dir.path().join("state/game.db"), &export)
            .unwrap(),
        (2, 0)
    );
    let content = std::fs::read_to_string(export).unwrap();
    assert!(!content.contains("private upstream detail"));
    let rows: Vec<Value> = content
        .lines()
        .map(|s| jsonv::from_str(s).unwrap())
        .collect();
    assert_eq!(
        rows[0]["failure_v1"],
        json!({"stage":"primary","model":crate::decisions::MODEL,
        "scope_min":0.8,"answer_min":0.7,"cause":{"http":503}})
    );
    assert_eq!(rows[1]["failure_v1"]["cause"], "timeout");
    assert_eq!(rows[1]["history"], json!([]));
}

#[tokio::test]
async fn failed_properties_do_not_capture_disabled_or_blocked_questions() {
    let (dir, store) = setup().await;
    let (game, primary, _) = review_bot(&store).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    ask(&store, &game, &primary, "off", 503, "").await;
    let (game, primary, _) = review_bot_with_capture(&store, true).await;
    ask(
        &store,
        &game,
        &primary,
        "blocked",
        200,
        r#"{"prompt_feedback":{"block_reason":"SAFETY"}}"#,
    )
    .await;
    verify_unchanged_round(&store).await;
    store.close().await.unwrap();
    let file = dir.path().join("failures.jsonl");
    std::assert_matches!(
        ReplayExport::Failures.write(&dir.path().join("state/game.db"), &file),
        Err(ExportError::NoFailures(0))
    );
    assert!(!file.exists());
}

#[tokio::test]
async fn failed_properties_roll_back_with_the_reply_without_repeating_the_call() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, primary, _) = review_bot_with_capture(&store, true).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    store
        .test_execute(
            "CREATE TEMP TRIGGER reject_error_reply BEFORE INSERT ON iris_reply_outbox
        WHEN NEW.message_id = 'broken' AND EXISTS(SELECT 1 FROM game_replay_failures)
        BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
        )
        .await;
    admit(&store, "broken", "/스자 미국에 있어?", "b").await;
    let (result, _) = tokio::join!(game.inbox_once(budget()), serve(primary, 503, ""));
    std::assert_matches!(result, Err(crate::bot::Error::State(Error::Sql(_))));
    store.advance_replay_clock();
    assert_eq!(
        game.inbox_once(budget()).await.unwrap(),
        Progress::Quarantined
    );
    assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
    store
        .db
        .read(|db| -> Result<(), Error> {
            assert!(db.query_one(
                "SELECT NOT EXISTS(SELECT 1 FROM game_replay_failures)
            AND NOT EXISTS(SELECT 1 FROM iris_reply_outbox WHERE message_id='broken')
            AND EXISTS(SELECT 1 FROM iris_webhook_inbox WHERE payload->>'messageId'='broken'
                       AND model_started=1 AND status='manual_review')",
                [],
                |r| r.get::<_, bool>(0)
            )?);
            Ok(())
        })
        .await
        .unwrap();
    verify_unchanged_round(&store).await;
    let mut metrics = String::new();
    game.write_metrics(&mut metrics).unwrap();
    assert!(metrics.contains("twentyq_decisions_requests_total 1\n"));
}

#[tokio::test]
async fn failed_properties_omit_prior_history_when_capture_started_mid_game() {
    let (dir, store) = setup().await;
    let (game, primary, _) = review_bot(&store).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    ask(
        &store,
        &game,
        &primary,
        "before",
        200,
        &property("yes", 0.99).to_string(),
    )
    .await;
    let (game, primary, _) = review_bot_with_capture(&store, true).await;
    admit(&store, "after", "/스자 미국에도 있어?", "b").await;
    let (result, _) = tokio::join!(
        game.inbox_once(budget()),
        serve(primary, 200, "invalid json")
    );
    assert_eq!(result.unwrap(), Progress::Completed);
    store.close().await.unwrap();
    let failure = read_failure(dir.path());
    assert_eq!(failure["after"], 1);
    assert_eq!(failure["history"], Value::Null);
    assert_eq!(failure["failure_v1"]["cause"], "invalid_response");
    assert!(!failure.to_string().contains("아시아"));
}

const WINDOW: &[(&str, &str)] = &[
    ("TWENTYQ_REPLAY_CAPTURE", "true"),
    ("TWENTYQ_REPLAY_CAPTURE_UNTIL", "2027-01-15T08:00:01Z"),
];

#[tokio::test]
async fn capture_deadline_excludes_a_late_settlement_and_does_not_restart() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, primary) = bot(&store, WINDOW).await;
    local(&store, &game, "start", "/스자 시작 장소", "a").await;
    ask(
        &store,
        &game,
        &primary,
        "prior",
        200,
        &property("yes", 0.98).to_string(),
    )
    .await;
    admit(&store, "late", "/스자 한국에도 있어?", "b").await;
    let respond = async {
        serve(primary, 200, &property("no", 0.99).to_string()).await;
        store.clock.millis.store(NOW + 1000, Ordering::Relaxed);
    };
    let (result, ()) = tokio::join!(game.inbox_once(budget()), respond);
    assert_eq!(result.unwrap(), Progress::Completed);
    let round = store
        .round(SCOPE.into(), "a".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(round.questions.len(), 2);
    assert!(round.questions[0].trace.is_some());
    assert!(round.questions[1].trace.is_none());
    let (restarted, listener) = bot(&store, WINDOW).await;
    admit(&store, "after", "/스자 유럽에 있어?", "a").await;
    let (result, _) = tokio::join!(restarted.inbox_once(budget()), serve(listener, 503, ""));
    assert_eq!(result.unwrap(), Progress::Completed);
    check_capture_counts(&store, 0, 0).await;
}

async fn check_capture_counts(store: &Store, completed: i64, failed: i64) {
    let counts = store
        .db
        .read(|db| -> Result<(i64, i64), Error> {
            Ok(db.query_one(
                "SELECT (SELECT count(*) FROM game_replay_transcripts),
            (SELECT count(*) FROM game_replay_failures)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(counts, (completed, failed));
}

#[tokio::test]
async fn capture_deadline_controls_both_failure_and_completion_at_the_boundary() {
    for (millis, expected) in [(999, 1), (1000, 0)] {
        let (_dir, store) = setup().await;
        store.clock.millis.store(NOW, Ordering::Relaxed);
        let (game, primary) = bot(&store, WINDOW).await;
        local(&store, &game, "start", "/스자 시작", "a").await;
        let round = store
            .round(SCOPE.into(), "a".into())
            .await
            .unwrap()
            .unwrap();
        admit(&store, "error", "/스자 사람이 쓰니?", "a").await;
        let respond = async {
            serve(primary, 503, "").await;
            store.clock.millis.store(NOW + millis, Ordering::Relaxed);
        };
        let (result, ()) = tokio::join!(game.inbox_once(budget()), respond);
        assert_eq!(result.unwrap(), Progress::Completed);
        local(
            &store,
            &game,
            "finish",
            &format!("/스자 정답 {}", round.topic.name),
            "a",
        )
        .await;
        check_capture_counts(&store, expected, expected).await;
        assert!(
            reply(&store, "finish", "reply")
                .await
                .contains("정답입니다!")
        );
    }
}

#[tokio::test]
async fn replay_transcripts_and_failures_retain_for_three_weeks() {
    const THREE_WEEKS_MS: i64 = 21 * 24 * 60 * 60 * 1_000;
    const ONE_WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, primary) = bot(&store, WINDOW).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    let round = store
        .round(SCOPE.into(), "a".into())
        .await
        .unwrap()
        .unwrap();
    admit(&store, "error", "/스자 사람이 쓰니?", "a").await;
    let (result, _) = tokio::join!(game.inbox_once(budget()), serve(primary, 503, ""));
    assert_eq!(result.unwrap(), Progress::Completed);
    local(
        &store,
        &game,
        "finish",
        &format!("/스자 정답 {}", round.topic.name),
        "a",
    )
    .await;
    let expiries = store
        .db
        .read(|db| -> Result<(i64, i64), Error> {
            Ok(db.query_one(
                "SELECT (SELECT expires_at FROM game_replay_transcripts),
            (SELECT expires_at FROM game_replay_failures)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(expiries, (NOW + THREE_WEEKS_MS, NOW + THREE_WEEKS_MS));
    store
        .clock
        .millis
        .store(NOW + ONE_WEEK_MS, Ordering::Relaxed);
    store.cleanup().await.unwrap();
    check_capture_counts(&store, 1, 1).await;
    store
        .clock
        .millis
        .store(NOW + THREE_WEEKS_MS - 1, Ordering::Relaxed);
    store.cleanup().await.unwrap();
    check_capture_counts(&store, 1, 1).await;
    store
        .clock
        .millis
        .store(NOW + THREE_WEEKS_MS, Ordering::Relaxed);
    assert!(store.cleanup().await.unwrap().deleted >= 2);
    check_capture_counts(&store, 0, 0).await;
}
