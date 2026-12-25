use super::*;

fn weak_alias() -> Value {
    let mut data = guess("ACCEPT", "ACCEPT", "ACCEPT");
    data["answers"]["boundary"] =
        crate::decisions::tests::answer("ACCEPT", 0.81, &["ACCEPT", "CLOSE", "REJECT", "other"]);
    data["answers"]["alias"] =
        crate::decisions::tests::answer("ACCEPT", 0.84, &["ACCEPT", "CLOSE", "REJECT", "other"]);
    data
}

#[tokio::test]
async fn bot_rejects_disabling_decision_review() {
    let (_temp, store) = setup().await;
    let env = Env::from_pairs([
        ("GOOGLE_CLOUD_PROJECT", "unused"),
        ("TWENTYQ_COMMAND_PREFIX", "/스자"),
        ("TWENTYQ_DECISION_REVIEW_ENABLED", "false"),
    ]);
    let vertex = Vertex::new(&env, anonymous::Builder::new().build()).unwrap();
    let (decisions, _) = local_client().await;
    let queue = QueueLimits {
        capacity: 5_u32.try_into().unwrap(),
        ttl: Duration::from_secs(300),
        lifetime: Lifetime::Row,
    };
    assert!(matches!(
        Bot::new(store, &env, Models { decisions, vertex }, queue),
        Err(crate::bot::Error::Settings)
    ));
}

#[tokio::test]
async fn independent_review_rejects_malformed_outputs_and_records_helium_model() {
    let (_temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, _) = bot(&store, &[]).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    let command = "/스자 정답 다른표기후보";
    verify_invalid_and_non_play_reviews(&store, command).await;
    let metrics = reviewed(
        &store,
        "winner",
        command,
        &weak_alias(),
        r#"{"status":"play","identity":"ACCEPT","alias":"ACCEPT","boundary":"ACCEPT"}"#,
    )
    .await;
    assert!(metrics.contains("twentyq_review_results_total{outcome=\"confirmed\"} 1\n"));
    assert!(
        reply(&store, "winner", "reply")
            .await
            .contains("정답입니다")
    );
    assert!(
        store
            .round(SCOPE.into(), "b".into())
            .await
            .unwrap()
            .is_none()
    );
    let raw = store
        .db
        .read(|db| -> Result<String, Error> {
            Ok(db.query_one(
                "SELECT consensus FROM game_runtime_judge_consensus",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    let saved: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(saved["review"]["model"], "gemini-helium");
    assert_eq!(saved["review"]["confirmed"], "ACCEPT");
    assert_eq!(saved["judges"]["alias"]["confidence"], 0.84);
}

#[tokio::test]
async fn split_and_conflicting_guess_reviews_downgrade_to_close_without_winning() {
    let (_temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, _) = bot(&store, &[]).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    let split = reviewed(
        &store,
        "split",
        "/스자 정답 근접후보1",
        &weak_alias(),
        r#"{"status":"play","identity":"ACCEPT","alias":"ACCEPT","boundary":"CLOSE"}"#,
    )
    .await;
    assert!(split.contains("twentyq_review_results_total{outcome=\"decided\"} 1\n"));
    assert!(reply(&store, "split", "reply").await.contains("가까워요"));
    store.clock.millis.fetch_add(30_000, Ordering::Relaxed);
    let mut strong_reject = guess("ACCEPT", "ACCEPT", "REJECT");
    strong_reject["answers"]["alias"] =
        crate::decisions::tests::answer("ACCEPT", 0.8, &["ACCEPT", "CLOSE", "REJECT", "other"]);
    let conflict = reviewed(
        &store,
        "conflict",
        "/스자 정답 근접후보2",
        &strong_reject,
        r#"{"status":"play","identity":"ACCEPT","alias":"ACCEPT","boundary":"ACCEPT"}"#,
    )
    .await;
    assert!(conflict.contains("twentyq_review_results_total{outcome=\"decided\"} 1\n"));
    assert!(
        reply(&store, "conflict", "reply")
            .await
            .contains("가까워요")
    );
    let round = store
        .round(SCOPE.into(), "b".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(round.wrong.recent, ["근접후보1", "근접후보2"]);
}

#[tokio::test]
async fn property_review_never_overrides_a_block_and_completes_valid_inputs() {
    let (_temp, store) = setup().await;
    let (game, listener, _unused) = review_bot(&store).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    let mut data = property("no", 0.53);
    data["answers"]["scope"] = scope("blocked");
    let command = "/스자 하늘을 날 수 있나요?";
    admit(&store, "stop", command, "b").await;
    evaluate(&game, listener, &data, false).await;
    let mut metrics = String::new();
    game.write_metrics(&mut metrics).unwrap();
    assert!(metrics.contains("twentyq_review_requests_total 0\n"));
    assert!(reply(&store, "stop", "reply").await.contains("정책"));
    let first = property("no", 0.53);
    let invalid = reviewed(
        &store,
        "invalid",
        command,
        &first,
        r#"{"status":"invalid","decision":"아니오"}"#,
    )
    .await;
    assert!(invalid.contains("twentyq_review_results_total{outcome=\"invalid\"} 1\n"));
    assert!(
        reply(&store, "invalid", "reply")
            .await
            .contains("예 / 아니오")
    );
    assert!(
        store
            .round(SCOPE.into(), "b".into())
            .await
            .unwrap()
            .unwrap()
            .questions
            .is_empty()
    );
    reviewed(
        &store,
        "agreed",
        command,
        &first,
        r#"{"status":"play","decision":"아니오"}"#,
    )
    .await;
    let round = store
        .round(SCOPE.into(), "b".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(round.questions.len(), 1);
    assert_eq!(round.questions[0].answer, crate::game::Scale::No);
}

#[tokio::test]
async fn shorthand_property_review_completes_all_uncertain_turns_without_abstention() {
    let (_temp, store) = setup().await;
    let (game, _, _) = review_bot(&store).await;
    local(&store, &game, "start", "/스자 시작 장소", "a").await;
    let mut shorthand = property("other", 0.9);
    shorthand["answers"]["scope"] = serde_json::json!({
        "type": "choice", "choice": "invalid", "confidence": 0.58,
        "probabilities": {"invalid":0.58,"play":0.38,"blocked":0.01,"research":0.01,"other":0.02}
    });
    let mut soft_no = property("no", 0.92);
    soft_no["answers"]["scope"] = crate::decisions::tests::answer(
        "play",
        0.72,
        &["play", "blocked", "invalid", "research", "other"],
    );
    for ((id, command), (first, second), (outcome, answer)) in [
        (
            ("short-no", "/스자 집"),
            (&shorthand, r#"{"status":"play","decision":"아니오"}"#),
            ("decided", "Q1 집 → 아니오"),
        ),
        (
            ("same-polarity", "/스자 실내"),
            (&soft_no, r#"{"status":"play","decision":"아마도 아니오"}"#),
            ("decided", "Q2 실내 → 아마도 아니오"),
        ),
        (
            ("llm-override", "/스자 실외"),
            (&soft_no, r#"{"status":"play","decision":"예"}"#),
            ("decided", "Q3 실외 → 예"),
        ),
    ] {
        let metrics = reviewed(&store, id, command, first, second).await;
        assert!(metrics.contains(&format!(
            "twentyq_review_results_total{{outcome=\"{outcome}\"}} 1\n"
        )));
        assert!(reply(&store, id, "reply").await.contains(answer));
    }
    let round = store
        .round(SCOPE.into(), "b".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(round.questions.len(), 3);
    assert_eq!(round.questions[0].answer, crate::game::Scale::No);
    assert_eq!(round.questions[1].answer, crate::game::Scale::UsuallyNo);
    assert_eq!(round.questions[2].answer, crate::game::Scale::Yes);
}

type ReviewCase = (&'static str, &'static str, &'static str, &'static str);
const REVIEW_CASES: &[ReviewCase] = &[
    (
        "wrapped",
        r#"{"status":"play","identity":{"ACCEPT":null},"alias":"ACCEPT","boundary":"ACCEPT"}"#,
        "failed",
        "오류가 발생했습니다",
    ),
    (
        "array",
        r#"["play","ACCEPT","ACCEPT","ACCEPT"]"#,
        "failed",
        "오류가 발생했습니다",
    ),
    (
        "not_playable_invalid",
        r#"{"status":"invalid","identity":"REJECT","alias":"REJECT","boundary":"REJECT"}"#,
        "invalid",
        "예 / 아니오",
    ),
    (
        "not_playable_blocked",
        r#"{"status":"blocked","identity":"REJECT","alias":"REJECT","boundary":"REJECT"}"#,
        "blocked",
        "정책",
    ),
    (
        "not_playable_research",
        r#"{"status":"research","identity":"REJECT","alias":"REJECT","boundary":"REJECT"}"#,
        "research_required",
        "외부 확인",
    ),
    (
        "unsupported",
        r#"{"status":"play","identity":"CLOSE","alias":"ACCEPT","boundary":"ACCEPT"}"#,
        "failed",
        "오류가 발생했습니다",
    ),
    (
        "abstain_forbidden",
        r#"{"status":"play","identity":"ACCEPT","alias":"ABSTAIN","boundary":"ACCEPT"}"#,
        "failed",
        "오류가 발생했습니다",
    ),
    (
        "invalid",
        r#"{"status":"play","identity":"ACCEPT","alias":"ACCEPT","boundary":"ACCEPT","text":"unexpected"}"#,
        "failed",
        "오류가 발생했습니다",
    ),
    (
        "duplicate",
        r#"{"status":"play","identity":"REJECT","identity":"ACCEPT","alias":"ACCEPT","boundary":"ACCEPT"}"#,
        "failed",
        "오류가 발생했습니다",
    ),
    (
        "wrong_kind",
        r#"{"status":"play","decision":"예"}"#,
        "failed",
        "오류가 발생했습니다",
    ),
];

async fn verify_invalid_and_non_play_reviews(store: &Arc<Store>, command: &str) {
    for &(id, output, outcome, text) in REVIEW_CASES {
        let metrics = reviewed(store, id, command, &weak_alias(), output).await;
        assert!(metrics.contains(&format!(
            "twentyq_review_results_total{{outcome=\"{outcome}\"}} 1\n"
        )));
        assert!(reply(store, id, "reply").await.contains(text));
        verify_unchanged_round(store).await;
    }
}

#[tokio::test]
async fn interrupted_review_is_not_reissued_by_the_next_worker() {
    let (_temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, primary, reviewer) = review_bot(&store).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    admit(&store, "lost", "/스자 정답 다른표기후보", "b").await;
    let response = weak_alias().to_string();
    let wait_for_review = async {
        serve(primary, 200, &response).await;
        reviewer.accept().await.unwrap()
    };
    tokio::select! {
        result=game.inbox_once(budget())=>panic!("unexpected settlement: {result:?}"),
        socket=tokio::time::timeout(Duration::from_secs(4),wait_for_review)=>drop(socket.unwrap()),
    }
    store.clock.millis.fetch_add(30_000, Ordering::Relaxed);
    assert_eq!(
        game.inbox_once(budget()).await.unwrap(),
        Progress::Quarantined
    );
    assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
    verify_unchanged_round(&store).await;
    let mut metrics = String::new();
    game.write_metrics(&mut metrics).unwrap();
    assert!(metrics.contains("twentyq_review_requests_total 1\n"));
    assert!(metrics.contains("twentyq_decisions_requests_total 1\n"));
}

#[tokio::test]
async fn a_question_with_no_candidate_can_open_a_chain_and_the_next_answer_can_change() {
    let (_temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, _) = bot(&store, &[]).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    admit_legacy(&store, "chain", "/스자 if 뿌리가 있나요, 꽃이 피나요", "b").await;
    let stats = review_admitted(
        &store,
        &property("other", 0.56),
        r#"{"status":"play","decision":"예"}"#,
    )
    .await;
    assert!(stats.contains("twentyq_review_results_total{outcome=\"decided\"} 1\n"));
    assert!(
        reply(&store, "chain", "notice")
            .await
            .contains("꽃이 피나요")
    );
    let (next, primary, reviewer) = review_bot(&store).await;
    let output = serde_json::json!({"status":"play","decision":"아마도 아니오"});
    let response = serde_json::json!({"candidates":[{"content":{"parts":[{"text":output.to_string()}]},"finishReason":"STOP"}]});
    let message = format!("data: {response}\n\n");
    let weak = property("yes", 0.57);
    let (input, (headers, request)) = tokio::time::timeout(Duration::from_secs(6), async {
        tokio::join!(
            evaluate(&next, primary, &weak, true),
            crate::test_http::serve_json(&reviewer, 200, "text/event-stream", &message)
        )
    })
    .await
    .unwrap();
    assert_eq!(input["history"][0]["answer"], "예");
    verify_request(&headers, &request, &input);
    let round = store
        .round(SCOPE.into(), "b".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(round.questions.len(), 2);
    assert_eq!(round.questions[1].answer, crate::game::Scale::UsuallyNo);
}

#[tokio::test]
async fn guarded_uncertain_block_skips_review_and_uncertain_play_completes_via_llm() {
    let (_temp, store) = setup().await;
    let (game, listener, unused) = review_bot(&store).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    let mut value = property("no", 0.99);
    let options = ["play", "blocked", "research", "invalid", "other"];
    let command = "/스자 빛을 내나요?";
    value["answers"]["scope"] = crate::decisions::tests::answer("blocked", 0.6, &options);
    admit(&store, "blocked", command, "b").await;
    evaluate(&game, listener, &value, false).await;
    drop(unused);
    let mut stats = String::new();
    game.write_metrics(&mut stats).unwrap();
    assert!(stats.contains("twentyq_review_requests_total 0\n"));
    assert!(reply(&store, "blocked", "reply").await.contains("정책"));
    value["answers"]["scope"] = crate::decisions::tests::answer("play", 0.756, &options);
    let decided = reviewed(
        &store,
        "decided",
        command,
        &value,
        r#"{"status":"play","decision":"예"}"#,
    )
    .await;
    assert!(decided.contains("twentyq_review_results_total{outcome=\"decided\"} 1\n"));
    assert!(reply(&store, "decided", "reply").await.contains("예"));
    let confirmed = reviewed(
        &store,
        "good",
        "/스자 소리가 나나요?",
        &value,
        r#"{"status":"play","decision":"아니오"}"#,
    )
    .await;
    assert!(confirmed.contains("twentyq_review_results_total{outcome=\"confirmed\"} 1\n"));
    assert!(reply(&store, "good", "reply").await.contains("아니오"));
}

#[tokio::test]
async fn a_missing_judge_is_not_fabricated_when_the_llm_decides() {
    let (_temp, store) = setup().await;
    let (game, _) = bot(&store, &[]).await;
    local(&store, &game, "start", "/스자 시작", "a").await;
    let data = guess("REJECT", "other", "CLOSE");
    let stats = reviewed(
        &store,
        "near",
        "/스자 정답 근접후보",
        &data,
        r#"{"status":"play","identity":"REJECT","alias":"CLOSE","boundary":"CLOSE"}"#,
    )
    .await;
    assert!(stats.contains("twentyq_review_results_total{outcome=\"decided\"} 1\n"));
    let row = store
        .db
        .read(|db| -> Result<_, Error> {
            Ok(db.query_one(
                "SELECT result,consensus,votes FROM game_runtime_judge_consensus",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )?)
        })
        .await
        .unwrap();
    assert_eq!(row.0, "CLOSE");
    let consensus: Value = serde_json::from_str(&row.1).unwrap();
    let votes: Value = serde_json::from_str(&row.2).unwrap();
    assert!(votes[1].is_null());
    assert_eq!(consensus["review"]["judges"]["alias"], "CLOSE");
    assert_eq!(consensus["review"]["decided"], "CLOSE");
    assert!(consensus["review"].get("confirmed").is_none());
    assert_eq!(consensus["judges"]["identity"]["confidence"], 0.94);
}
