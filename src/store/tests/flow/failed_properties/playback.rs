use super::*;
use crate::decisions::tests::Cause;
use crate::decisions::{FailedJudgment, Thresholds};
use crate::game::Scale;
use crate::store::replay::FailedProperty;

const EXAMPLES: &str = include_str!("../../../../../tests/fixtures/replay-failures.jsonl");

impl FailedJudgment {
    fn cause(&self) -> &Cause {
        match self {
            Self::Primary { cause, .. } | Self::Review { cause, .. } => cause,
        }
    }

    fn limits(&self) -> Thresholds {
        let (scope, answer) = match self {
            Self::Primary {
                scope_min,
                answer_min,
                ..
            } => (*scope_min, *answer_min),
            Self::Review { trace, .. } => trace.limits(),
        };
        Thresholds::new(scope, answer, 1.0, 1.0).unwrap()
    }
}

async fn fail(listener: &TcpListener, cause: &Cause) -> Value {
    let (status, content_type, body) = match cause {
        Cause::Timeout => return timeout_request(listener).await,
        Cause::Transport => {
            let (mut socket, _) = listener.accept().await.unwrap();
            return read_request(&mut socket).await.1;
        }
        Cause::Http(status) => (*status, "application/json", String::new()),
        Cause::InvalidStream | Cause::InvalidResponse => (200, "application/json", "?".into()),
        Cause::InvalidOutput => {
            let bad =
                json!({"candidates":[{"content":{"parts":[{"text":"{}"}]},"finishReason":"STOP"}]});
            (200, "text/event-stream", format!("data: {bad}\n\n"))
        }
        Cause::TooLarge => (200, "text/event-stream", " ".repeat((1 << 20) + 1)),
        Cause::Authentication => unreachable!("requires a different authentication backend"),
    };
    serve_json(listener, status, content_type, &body).await.1
}

async fn serve_failure(
    primary: &TcpListener,
    reviewer: &TcpListener,
    failure: &FailedJudgment,
) -> Value {
    match failure {
        FailedJudgment::Primary { cause, .. } => fail(primary, cause).await,
        FailedJudgment::Review { trace, cause } => {
            let (_, request) = serve_json(
                primary,
                200,
                "application/json",
                &trace.response().to_string(),
            )
            .await;
            if !matches!(cause, Cause::Authentication) {
                let review = fail(reviewer, cause).await;
                assert!(request["input"].eq(&review["contents"][0]["parts"][0]["text"]));
            }
            request
        }
    }
}

async fn replay_history(
    store: &Arc<Store>,
    game: &Bot,
    primary: &TcpListener,
    history: &[(String, Scale)],
) {
    for (n, (text, answer)) in history.iter().enumerate() {
        let command = format!("/스자 질문 {text}");
        admit(store, &format!("prior-{n}"), &command, "a").await;
        let choice = match answer {
            Scale::Yes => "yes",
            Scale::UsuallyYes => "usually_yes",
            Scale::UsuallyNo => "usually_no",
            Scale::No => "no",
        };
        let body = property(choice, 0.99).to_string();
        let (result, _) = tokio::join!(
            game.inbox_once(budget()),
            serve_json(primary, 200, "application/json", &body)
        );
        assert_eq!(result.unwrap(), Progress::Completed);
    }
}

async fn replay(entry: &FailedProperty, history: &[(String, Scale)]) {
    let (dir, store) = setup().await;
    let failure = &entry.failure_v1;
    let (mut game, primary, reviewer) =
        review_bot_configured(&store, true, failure.limits(), Some(failure)).await;
    game.pin_replay_topic(
        entry.category,
        Some(&entry.topic_sha256),
        vec![(0.8, 0.8); history.len()],
    );
    let start = format!("/스자 시작 {}", entry.category.key());
    local(&store, &game, "start", &start, "a").await;
    replay_history(&store, &game, &primary, history).await;
    let request = submit_failure(&store, &game, &primary, &reviewer, entry).await;
    verify_input(&request, entry, history);
    verify_outcome(&store, &game, entry).await;
    verify_export(&read_failure(dir.path()), entry);
}

async fn submit_failure(
    store: &Arc<Store>,
    game: &Bot,
    primary: &TcpListener,
    reviewer: &TcpListener,
    entry: &FailedProperty,
) -> Value {
    let command = format!("/스자 질문 {}", entry.question);
    admit(store, "error", &command, "b").await;
    let (result, request) = tokio::join!(
        game.inbox_once(budget()),
        serve_failure(primary, reviewer, &entry.failure_v1)
    );
    assert_eq!(result.unwrap(), Progress::Completed);
    request
}

fn verify_export(row: &Value, entry: &FailedProperty) {
    assert!(row["question"].eq(&entry.question));
    assert!(row["history"].eq(&json!(entry.history)));
    assert!(row["failure_v1"].eq(&json!(entry.failure_v1)));
    assert!(row["topic_sha256"].eq(&entry.topic_sha256));
    assert_eq!(row["after"], entry.after);
}

fn verify_input(request: &Value, entry: &FailedProperty, history: &[(String, Scale)]) {
    let input: Value = jsonv::from_str(request["input"].as_str().unwrap()).unwrap();
    let expected: Vec<_> = history
        .iter()
        .map(|(q, a)| json!({"question":q,"answer":a}))
        .collect();
    assert!(input["question"].eq(&entry.question));
    assert!(
        input["history"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .eq(&expected)
    );
}

async fn verify_outcome(store: &Store, game: &Bot, entry: &FailedProperty) {
    verify_reply(store, entry.failure_v1.cause()).await;
    verify_game(store, game, entry.after).await;
    store.close().await.unwrap();
}

async fn verify_reply(store: &Store, cause: &Cause) {
    let message = if matches!(cause, Cause::Timeout) {
        "error.ai_timeout"
    } else {
        "error.generic_error"
    };
    assert!(
        reply(store, "error", "reply")
            .await
            .eq(&crate::message_templates::Messages::sample().fixed(message))
    );
}

async fn verify_game(store: &Store, game: &Bot, after: usize) {
    assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
    let state = store
        .round(SCOPE.into(), "a".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.questions.len(), after);
    assert_eq!(state.players.len(), 1);
}

async fn run(lines: &str) -> (usize, usize) {
    let mut tested = 0;
    let mut skipped = 0;
    for (index, line) in lines.lines().enumerate() {
        let entry = FailedProperty::read(line)
            .unwrap_or_else(|_| panic!("invalid failure at line {}", index + 1));
        let Some(history) = entry.history.as_deref() else {
            skipped += 1;
            continue;
        };
        if crate::topics::Catalog::archived_topic(entry.category, &entry.topic_sha256).is_none() {
            skipped += 1;
            continue;
        }
        tokio::time::timeout(Duration::from_secs(60), replay(&entry, history))
            .await
            .unwrap_or_else(|_| panic!("failure at line {} did not settle", index + 1));
        tested += 1;
    }
    (tested, skipped)
}

#[tokio::test]
async fn archived_failures() {
    let file = std::env::var_os("TWENTYQ_FAILURE_FILE");
    let lines = match &file {
        Some(path) => std::fs::read_to_string(path).expect("cannot read failure fixtures"),
        None => EXAMPLES.to_owned(),
    };
    let (tested, skipped) = run(&lines).await;
    println!("failures={tested} skipped={skipped}");
    assert!(tested > 0, "no reproducible failure");
    if file.is_none() {
        assert_eq!((tested, skipped), (2, 0));
    }
}

#[tokio::test]
async fn other_property_errors_round_trip_through_mock_transports() {
    let mut lines = String::new();
    for line in EXAMPLES.lines() {
        let mut sample: Value = jsonv::from_str(line).unwrap();
        let mut causes = vec![json!("transport"), json!("too_large"), json!({"http":400})];
        if sample["failure_v1"]["stage"] == "primary" {
            causes.extend([json!("timeout"), json!("invalid_response")]);
        } else {
            sample["failure_v1"]["trace"]["review_model"] = json!("gemini-local-vertex");
            causes.extend([
                json!("invalid_stream"),
                json!("invalid_output"),
                json!("authentication"),
            ]);
        }
        for cause in causes {
            sample["failure_v1"]["cause"] = cause;
            lines.push_str(&sample.to_string());
            lines.push('\n');
        }
    }
    assert_eq!(run(&lines).await, (lines.lines().count(), 0));
}

#[test]
fn inconsistent_failures_do_not_enter_playback() {
    let base: Value = jsonv::from_str(EXAMPLES.lines().nth(1).unwrap()).unwrap();
    for (path, value) in [
        ("/after", json!(2)),
        ("/question", json!("정답 우주")),
        ("/history/0/0", base["question"].clone()),
        ("/failure_v1/trace/answer_min", json!(0.4)),
        ("/failure_v1/trace/review_model", Value::Null),
        ("/failure_v1/cause", json!({"http":200})),
        ("/failure_v1/cause", json!("invalid_response")),
        ("/failure_v1/trace/answers/answer/confidence", json!(2.0)),
    ] {
        let mut bad = base.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(
            FailedProperty::read(&bad.to_string()).is_err(),
            "accepted {path}"
        );
    }
}
