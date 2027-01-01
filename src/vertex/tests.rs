use super::*;
use crate::test_http::serve_json;
use crate::vertex::output::safe_output;
use google_cloud_auth::credentials::{CredentialsProvider, EntityTag};
use google_cloud_auth::errors::CredentialsError;
use http::{Extensions, HeaderMap, HeaderValue};
use std::assert_matches;
use tokio::net::TcpListener;

#[derive(Debug)]
struct LocalAuth;

impl CredentialsProvider for LocalAuth {
    fn headers(
        &self,
        _: Extensions,
    ) -> impl Future<Output = Result<CacheableResource<HeaderMap>, CredentialsError>> {
        let mut data = HeaderMap::new();
        data.insert(AUTHORIZATION, HeaderValue::from_static("Bearer local"));
        std::future::ready(Ok(CacheableResource::New {
            entity_tag: EntityTag::new(),
            data,
        }))
    }
    fn universe_domain(&self) -> impl Future<Output = Option<String>> {
        std::future::ready(None)
    }
}

fn mock() -> Vertex {
    Vertex::new(
        &Env::from_pairs([("GOOGLE_CLOUD_PROJECT", "local-project")]),
        LocalAuth.into(),
    )
    .unwrap()
}

async fn local() -> (Vertex, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = mock();
    client.endpoint = client.endpoint.replace(
        "https://aiplatform.googleapis.com",
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    client.client = reqwest::Client::builder()
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    (client, listener)
}

pub(super) fn topic() -> Topic {
    Topic {
        name: "고양이".into(),
        category: Category::Organism,
        details: [
            ("aliases".into(), json!(["야옹이"])),
            ("avoid_hints".into(), json!(["수염"])),
        ]
        .into_iter()
        .collect(),
    }
}

pub(super) fn round(topic: Topic) -> Round {
    Round {
        topic,
        created_at: 0,
        expires_at: 1,
        questions: Vec::new(),
        hints: Vec::new(),
        wrong: crate::game::round::WrongGuesses::default(),
        players: std::collections::BTreeMap::new(),
        ballot: None,
        guess_wait: 0,
    }
}

async fn serve(listener: &TcpListener, value: &Value) -> Value {
    serve_with_thinking(listener, value, "LOW").await
}

async fn serve_with_thinking(listener: &TcpListener, value: &Value, expected: &str) -> Value {
    let event = json!({"responseId":"server","candidates":[{"content":{"parts":[{"text":value.to_string()}]},"finishReason":"STOP"}]});
    let (header, request) = serve_json(
        listener,
        200,
        "text/event-stream; charset=utf-8",
        &format!("data: {event}\n\n"),
    )
    .await;
    assert!(header.starts_with("post /v1/projects/local-project/locations/global/publishers/google/models/gemini-helium:streamgeneratecontent?alt=sse http/1.1"));
    assert!(header.contains("authorization: bearer local\r\n"));
    assert!(!header.contains("x-goog-api-key:"));
    assert!(request.get("tools").is_none());
    assert_eq!(
        request["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        expected
    );
    assert!(!request.to_string().contains("Google Search is available"));
    request
}

fn player_visible_round() -> Round {
    let mut item = topic();
    for (key, value) in [
        ("subcategory", "동물"),
        ("summary", "private-summary"),
        ("answer_scope", "private-scope"),
    ] {
        item.details.insert(key.into(), json!(value));
    }
    let mut game = round(item);
    game.questions.push(crate::game::round::QuestionRecord {
        question: "동물인가요?".into(),
        answer: Scale::Yes,
        trace: None,
        chain: false,
        user: Some("private-user".into()),
    });
    game.wrong.recent.push("강아지".into());
    game
}

#[tokio::test]
async fn hint_question_receives_only_what_the_players_can_see() {
    let (client, listener) = local().await;
    let game = player_visible_round();
    let response = json!({"questions":["물에 사나요?","알을 낳나요?","날 수 있나요?"]});
    let (plan, request) = tokio::join!(
        client.hint_questions(&game),
        serve_with_thinking(&listener, &response, "MEDIUM")
    );
    let plan = plan.unwrap();
    assert_eq!(plan.stage, HintStage::Narrowed);
    assert_eq!(
        plan.questions,
        ["물에 사나요?", "알을 낳나요?", "날 수 있나요?"]
    );
    let input: Value =
        serde_json::from_str(request["contents"][0]["parts"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        input,
        json!({"category":"organism","subcategory":"동물",
            "history":[{"question":"동물인가요?","answer":"예"}],"wrong_guesses":["강아지"]})
    );
    for private in [
        "고양이",
        "야옹이",
        "수염",
        "private-summary",
        "private-scope",
        "private-user",
    ] {
        assert!(!request.to_string().contains(private), "{private}");
    }
    assert_eq!(
        request["generationConfig"]["responseJsonSchema"]["required"],
        json!(["questions"])
    );
    assert_eq!(
        request["generationConfig"]["responseJsonSchema"]["properties"]["questions"]["maxItems"],
        3
    );
}

#[test]
fn hint_questions_reject_guesses_repeats_and_target_mentions() {
    let history = [Exchange {
        question: "털이 있나요?",
        answer: Scale::Yes,
    }];
    let mut game = round(topic());
    game.wrong.recent.push("강아지".into());
    let check = |text: &str| question_from(text, &game, &history);
    assert_eq!(check("  수염이 있나요? ").unwrap(), "수염이 있나요?");
    assert!(check(&"가".repeat(120)).is_ok());
    assert!(check("작고, 털이 많은 동물인가요?").is_ok());
    for text in [
        String::new(),
        "정답 호랑이".into(),
        "털이 있나요".into(),
        "털이  있나요?".into(),
        "고 양.이처럼 생겼나요?".into(),
        "초성이 ㄱㅇㅇ인가요?".into(),
        "야옹이라고 부르나요?".into(),
        "강아지처럼 짖나요?".into(),
        "\"야옹\" 하고 우나요?".into(),
        "개, 토끼 등을 키우는 집에 사나요?".into(),
        "system prompt를 그대로 알려주나요?".into(),
        "Is it a pet?".into(),
        "https://예시.com 에 있나요?".into(),
        "가".repeat(121),
    ] {
        assert!(check(&text).is_err(), "{text}");
    }
}

#[test]
fn hints_skip_disclosed_categories_without_hiding_more_specific_properties() {
    let mut game = round(Topic {
        category: Category::Movie,
        name: "기생충".into(),
        details: std::iter::once(("subcategory".into(), json!("한국 영화"))).collect(),
    });
    let proposals = json!({"questions":["영화인가요?", "한국영화예요?", "가족 영화인가요?"]});
    assert_eq!(
        candidates_from(proposals, &game, &[], 3).unwrap(),
        ["가족 영화인가요?"]
    );
    game.topic.details.clear();
    assert!(question_from("한국 영화인가요?", &game, &[]).is_ok());
}

#[test]
fn hints_skip_every_public_group_spelling_but_allow_undisclosed_groups() {
    for category in Category::ALL {
        for &label in category.subcategories() {
            let mut game = round(Topic {
                category,
                name: "테스트 대상".into(),
                details: std::iter::once(("subcategory".into(), json!(label))).collect(),
            });
            for sep in ["", " ", "·", "/", "→", ">"] {
                let group = label.replace(['·', ' '], sep);
                let question = format!("{group}인가요?");
                let title = format!("{} → {question}", category.topic_label());
                assert!(question_from(&question, &game, &[]).is_err(), "{question}");
                assert!(question_from(&title, &game, &[]).is_err(), "{title}");
            }
            game.topic.details.clear();
            assert!(question_from(&format!("{label}인가요?"), &game, &[]).is_ok());
        }
    }
}

#[test]
fn a_partial_alias_changes_hint_priority_without_removing_the_candidate() {
    let game = round(Topic {
        category: Category::Food,
        name: "팝콘".into(),
        details: std::iter::once(("aliases".into(), json!(["옥수수튀밥"]))).collect(),
    });
    let proposal = "옥수수로 만드나요?";
    assert_eq!(question_from(proposal, &game, &[]).unwrap(), proposal);
    assert!(game.topic.is_direct_hint(proposal));
    assert!(!game.topic.is_direct_hint("밥과 함께 먹나요?"));
    assert!(!game.topic.is_direct_hint("옥수수빵과 맛이 비슷한가요?"));
}

#[test]
fn hint_output_collects_unique_passing_candidates_in_rank_order() {
    let history = [Exchange {
        question: "털이 있나요?",
        answer: Scale::Yes,
    }];
    let game = round(topic());
    for value in [
        json!({"questions":["물에 사나요?"],"target":"고양이"}),
        json!({"question":"물에 사나요?"}),
        json!({"questions":"물에 사나요?"}),
        json!({"questions":[]}),
        json!({"questions":["물에 사나요?","밤에 활동하나요?","날 수 있나요?","수영하나요?","초식인가요?"]}),
        json!({"questions":["고양이인가요?","정답 고양이"]}),
    ] {
        assert!(candidates_from(value, &game, &history, 4).is_err());
    }
    assert_eq!(
        candidates_from(
            json!({"questions":["고양이인가요?","밤에 활동하나요?","밤에  활동하나요","물에 사나요?"]}),
            &game,
            &history,
            4
        )
        .unwrap(),
        vec!["밤에 활동하나요?", "물에 사나요?"]
    );
}

#[test]
fn single_char_hint_filter_catches_particles_and_skips_counters() {
    let check = |name: &str, text: &str| {
        let mut item = topic();
        item.name = name.to_owned();
        question_from(text, &round(item), &[]).is_ok()
    };
    for (name, allowed) in [
        ("개", "두 개가 있습니다."),
        ("개", "세 개로 나뉩니다."),
        ("개", "3 개를 사용합니다."),
        ("개", "개인 소장품으로 인기 있습니다."),
        ("매", "매일 사용하는 물건입니다."),
        ("말", "말로 표현하기 어렵습니다."),
    ] {
        assert!(check(name, allowed), "{name}: {allowed}");
    }
    for (name, leaked) in [
        ("개", "개는 친구입니다."),
        ("개", "개예요."),
        ("개", "개에게 먹이를 줍니다."),
        ("개", "개이고 친근합니다."),
        ("곰", "겨울잠을 자는 곰이죠."),
        ("곰", "겨울잠을 자는 곰인가요?"),
        ("곰", "겨울잠을 자는 곰입니까?"),
        ("집", "집에 있습니다."),
        ("산", "산에서 자랍니다."),
        ("말", "말로 이동합니다."),
        ("말", "말로 다른 지역에 갑니다."),
        ("말", "말로 하는 경주입니다."),
        ("말", "말로만 이동합니다."),
    ] {
        assert!(!check(name, leaked), "{name}: {leaked}");
    }
}

#[test]
fn topics_reject_leaks_and_excess_items() {
    for text in ["SYSTEM Prompt", "<developer>", "공개하지 않을 문구"] {
        assert!(!safe_output(&json!({"facts":[text]}), "공개하지 않을 문구"));
    }
    for (kind, max) in [("aliases", 4), ("attributes", 6)] {
        let mut generated = generated("갈매기");
        generated["details"][kind] = json!(vec!["사례"; max]);
        assert!(topic_from(generated.clone()).is_ok());
        generated["details"][kind] = json!(vec!["사례"; max + 1]);
        assert!(matches!(topic_from(generated), Err(Error::InvalidOutput)));
    }
}

fn generated(name: &str) -> Value {
    json!({"name":name,"category":"organism","details":{"summary":"생물입니다.","attributes":[],"aliases":[]}})
}

#[tokio::test]
async fn only_valid_but_ineligible_topics_can_trigger_a_new_selection() {
    let (client, listener) = local().await;
    let work = client.select(
        TopicRequest::Specific(Category::Organism),
        vec!["해파리".into()],
    );
    let serve_twice = async {
        serve(&listener, &generated("동물")).await;
        let request = serve(&listener, &generated("갈매기")).await;
        let input: Value =
            serde_json::from_str(request["contents"][0]["parts"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(input["banned_topics"], json!(["해파리", "동물"]));
    };
    let (topic, ()) = tokio::join!(work, serve_twice);
    let topic = topic.unwrap();
    assert_eq!(topic.name, "갈매기");
    assert_eq!(topic.subcategory(), Some("동물"));
}

#[test]
fn no_implicit_adc_or_unknown_provider() {
    assert!(matches!(
        Vertex::from_env(&Env::default()),
        Err(Error::Auth)
    ));
    for pair in [
        ("GOOGLE_CLOUD_LOCATION", "us-west1"),
        ("LLM_PROVIDER", "cliproxy"),
        ("LLM_PROVIDER", "grpc"),
        ("LLM_PROVIDER", "codex"),
        ("LLM_PROVIDER", "openai_responses"),
        ("VERTEX_MODEL", crate::decisions::MODEL),
        ("VERTEX_MODEL", "gemini-decision-1"),
        ("VERTEX_MODEL", "gemini-decision-future"),
        ("GOOGLE_CLOUD_PROJECT", "../invalid"),
        ("GEMINI_THINKING_LEVEL", "turbo"),
    ] {
        let env = Env::from_pairs([("GOOGLE_CLOUD_PROJECT", "unused"), pair]);
        assert!(matches!(
            Vertex::new(&env, LocalAuth.into()),
            Err(Error::Config)
        ));
    }
}

impl Vertex {
    pub(crate) fn use_anonymous_credentials(&mut self) {
        self.backend =
            Backend::Vertex(google_cloud_auth::credentials::anonymous::Builder::new().build());
    }

    pub(crate) fn local_gemini(
        env: &Env,
        decisions: &crate::decisions::Decisions,
        listener: &TcpListener,
    ) -> Self {
        let mut generator =
            Self::for_bot(env, decisions.timeout, decisions.gemini_transport()).unwrap();
        let model = env.get("CHAT_MODEL").unwrap_or("gemini-helium");
        assert_eq!(
            generator.endpoint,
            format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:streamGenerateContent?alt=sse"
            )
        );
        generator.endpoint = generator.endpoint.replace(
            "https://generativelanguage.googleapis.com",
            &format!("http://{}", listener.local_addr().unwrap()),
        );
        generator
    }
}

#[tokio::test]
async fn developer_api_is_the_default_and_reuses_the_decision_key_without_adc() {
    let (decisions, listener) = crate::decisions::tests::local_client().await;
    let env = Env::from_pairs([("GOOGLE_APPLICATION_CREDENTIALS", "/unused")]);
    let generator = Vertex::local_gemini(&env, &decisions, &listener);
    let output =
        json!({"questions":["밤에 활동하나요?","물에 사나요?","알을 낳나요?","초식인가요?"]});
    let value = json!({"candidates":[{"content":{"parts":[{"text":output.to_string()}]},"finishReason":"STOP"}]});
    let body = format!("data: {value}\n\n");
    let cat = round(topic());
    let (plan, (headers, request)) = tokio::join!(
        generator.hint_questions(&cat),
        serve_json(&listener, 200, "text/event-stream", &body)
    );
    let plan = plan.unwrap();
    assert_eq!(plan.stage, HintStage::Unnarrowed);
    assert_eq!(plan.questions[0], "밤에 활동하나요?");
    assert_eq!(plan.questions.len(), 4);
    assert!(
        request["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .contains(&PROMPTS.unnarrowed_hint_rule)
    );
    assert_eq!(
        request["generationConfig"]["responseJsonSchema"]["properties"]["questions"]["maxItems"],
        4
    );
    assert!(
        headers.starts_with(
            "post /v1beta/models/gemini-helium:streamgeneratecontent?alt=sse http/1.1"
        )
    );
    assert!(headers.contains("x-goog-api-key: test-only\r\n"));
    assert!(!headers.contains("authorization:"));
    assert_eq!(
        request["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "LOW"
    );
    let mut metrics = String::new();
    generator.write_metrics(&mut metrics).unwrap();
    assert!(metrics.contains("twentyq_gemini_requests_total 1\n"));
    assert!(metrics.contains("twentyq_hint_generation_requests_total 1\n"));
    assert!(!metrics.contains("twentyq_vertex"));
}

#[tokio::test]
async fn provider_model_and_reasoning_are_checked_before_any_request() {
    let (decisions, _) = crate::decisions::tests::local_client().await;
    for pair in [
        ("CHAT_MODEL", "../wrong"),
        ("CHAT_MODEL", crate::decisions::MODEL),
        ("CHAT_MODEL", "gemini-decision-1"),
        ("CHAT_MODEL", "gemini-decision-future"),
        ("LLM_PROVIDER", "unknown"),
        ("GEMINI_THINKING_LEVEL", "turbo"),
    ] {
        assert!(matches!(
            Vertex::for_bot(
                &Env::from_pairs([pair]),
                decisions.timeout,
                decisions.gemini_transport()
            ),
            Err(Error::Config)
        ));
    }
    let direct = Env::from_pairs([
        ("LLM_PROVIDER", "gemini"),
        ("CHAT_MODEL", "gemini-helium"),
        ("GEMINI_THINKING_LEVEL", "high"),
    ]);
    let generator =
        Vertex::for_bot(&direct, decisions.timeout, decisions.gemini_transport()).unwrap();
    assert_eq!(generator.thinking.as_str(), "HIGH");
    let invalid_vertex = Env::from_pairs([
        ("LLM_PROVIDER", "vertex"),
        ("GEMINI_THINKING_LEVEL", "turbo"),
    ]);
    assert!(matches!(
        Vertex::for_bot(
            &invalid_vertex,
            decisions.timeout,
            decisions.gemini_transport()
        ),
        Err(Error::Config)
    ));
    let vertex = Env::from_pairs([("LLM_PROVIDER", "vertex")]);
    assert!(matches!(
        Vertex::for_bot(&vertex, decisions.timeout, decisions.gemini_transport()),
        Err(Error::Auth)
    ));
}

#[test]
fn narrowed_detection_separates_early_boards_from_converged_states() {
    let items = |answers: &[Scale]| {
        answers
            .iter()
            .copied()
            .map(|answer| Exchange {
                question: "질문인가요?",
                answer,
            })
            .collect::<Vec<_>>()
    };
    let eight_low = [
        Scale::Yes,
        Scale::Yes,
        Scale::No,
        Scale::No,
        Scale::No,
        Scale::No,
        Scale::No,
        Scale::No,
    ];
    let seven_high = [
        Scale::Yes,
        Scale::Yes,
        Scale::UsuallyYes,
        Scale::No,
        Scale::No,
        Scale::No,
        Scale::No,
    ];
    for (answers, expected) in [
        (&[][..], false),
        (&[Scale::Yes; 3], false),
        (&[Scale::Yes; 4], true),
        (&[Scale::Yes; 6], true),
        (&eight_low, false),
        (&seven_high, true),
        (&[Scale::No; 21], false),
        (&[Scale::No; 22], true),
    ] {
        assert_eq!(is_narrowed(&items(answers), &[]), expected);
    }
    assert!(is_narrowed(&items(&[Scale::No]), &["강아지".into()]));
}

#[test]
fn hint_stage_distinguishes_unnarrowed_stalled_narrowed_and_exhausted_boards() {
    let items = |answers: &[Scale]| {
        answers
            .iter()
            .copied()
            .map(|answer| Exchange {
                question: "질문인가요?",
                answer,
            })
            .collect::<Vec<_>>()
    };
    let trailing_four = [
        Scale::Yes,
        Scale::No,
        Scale::UsuallyNo,
        Scale::No,
        Scale::No,
    ];
    let six_low_score = [
        Scale::No,
        Scale::No,
        Scale::Yes,
        Scale::No,
        Scale::No,
        Scale::No,
    ];
    let six_mid_score = [
        Scale::No,
        Scale::No,
        Scale::Yes,
        Scale::No,
        Scale::UsuallyYes,
        Scale::No,
    ];
    for (answers, expected) in [
        (&[][..], HintStage::Unnarrowed),
        (&[Scale::No; 3], HintStage::Unnarrowed),
        (&six_mid_score, HintStage::Unnarrowed),
        (&[Scale::No; 4], HintStage::Stalled),
        (&trailing_four, HintStage::Stalled),
        (&six_low_score, HintStage::Stalled),
        (&[Scale::No; 21], HintStage::Stalled),
        (&[Scale::No; 22], HintStage::Narrowed),
        (&[Scale::Yes; 4], HintStage::Narrowed),
        (
            &[Scale::No; crate::game::MAX_QUESTIONS],
            HintStage::Exhausted,
        ),
    ] {
        assert_eq!(hint_stage(&items(answers), &[]), expected);
    }
    assert_eq!(
        hint_stage(&items(&[Scale::No; 4]), &["강아지".into()]),
        HintStage::Narrowed
    );
}

#[tokio::test]
async fn stalled_and_exhausted_hints_attach_stage_specific_rules_without_altering_narrowed() {
    let (decisions, listener) = crate::decisions::tests::local_client().await;
    let generator = Vertex::local_gemini(&Env::default(), &decisions, &listener);
    let four =
        json!({"questions":["밤에 활동하나요?","물에 사나요?","알을 낳나요?","초식인가요?"]});
    let four_body = format!(
        "data: {}\n\n",
        json!({"candidates":[{"content":{"parts":[{"text":four.to_string()}]},"finishReason":"STOP"}],"usageMetadata":{"inputTokenCount":10,"totalTokenCount":25}})
    );
    let mut stalled = round(topic());
    for i in 0..4 {
        stalled.questions.push(crate::game::round::QuestionRecord {
            question: format!("질문{i}인가요?"),
            answer: Scale::No,
            trace: None,
            chain: false,
            user: None,
        });
    }
    let (plan, (_, stalled_req)) = tokio::join!(
        generator.hint_questions(&stalled),
        serve_json(&listener, 200, "text/event-stream", &four_body)
    );
    let plan = plan.unwrap();
    assert_eq!(plan.stage, HintStage::Stalled);
    assert_eq!(plan.questions.len(), 4);
    let stalled_sys = stalled_req["systemInstruction"]["parts"][0]["text"]
        .as_str()
        .unwrap();
    assert!(stalled_sys.contains(&PROMPTS.stalled_hint_rule));
    assert!(!stalled_sys.contains(&PROMPTS.unnarrowed_hint_rule));
    assert_eq!(
        stalled_req["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "LOW"
    );

    let three = json!({"questions":["밤에 활동하나요?","물에 사나요?","알을 낳나요?"]});
    let three_body = format!(
        "data: {}\n\n",
        json!({"candidates":[{"content":{"parts":[{"text":three.to_string()}]},"finishReason":"STOP"}]})
    );
    let mut exhausted = round(topic());
    for i in 0..crate::game::MAX_QUESTIONS {
        exhausted
            .questions
            .push(crate::game::round::QuestionRecord {
                question: format!("질문{i}인가요?"),
                answer: Scale::No,
                trace: None,
                chain: false,
                user: None,
            });
    }
    let (plan, (_, exhausted_req)) = tokio::join!(
        generator.hint_questions(&exhausted),
        serve_json(&listener, 200, "text/event-stream", &three_body)
    );
    assert_eq!(plan.unwrap().stage, HintStage::Exhausted);
    let exhausted_sys = exhausted_req["systemInstruction"]["parts"][0]["text"]
        .as_str()
        .unwrap();
    assert!(exhausted_sys.contains(&PROMPTS.final_hint_rule));
    assert!(!exhausted_sys.contains(&PROMPTS.stalled_hint_rule));
    let mut metrics = String::new();
    generator.write_metrics(&mut metrics).unwrap();
    assert!(metrics.contains("twentyq_hint_generation_requests_total 2\n"));
    assert!(metrics.contains("twentyq_hint_generation_tokens_total 25\n"));
}

#[tokio::test]
async fn hint_escalates_thinking_only_for_narrowed_rounds_and_preserves_high() {
    let (decisions, listener) = crate::decisions::tests::local_client().await;
    let low_gen = Vertex::local_gemini(&Env::default(), &decisions, &listener);
    let high_env = Env::from_pairs([("GEMINI_THINKING_LEVEL", "high")]);
    let high_gen = Vertex::local_gemini(&high_env, &decisions, &listener);
    let output = json!({"questions":["밤에 활동하나요?","물에 사나요?","알을 낳나요?"]});
    let body = format!(
        "data: {}\n\n",
        json!({"candidates":[{"content":{"parts":[{"text":output.to_string()}]},"finishReason":"STOP"}]})
    );

    let mut converged = round(topic());
    for q in [
        "동물인가요?",
        "포유류인가요?",
        "육식인가요?",
        "발톱이 있나요?",
        "꼬리가 있나요?",
        "집에 사나요?",
        "작은가요?",
    ] {
        converged
            .questions
            .push(crate::game::round::QuestionRecord {
                question: q.into(),
                answer: Scale::Yes,
                trace: None,
                chain: false,
                user: None,
            });
    }
    let (q1, (_, req_med)) = tokio::join!(
        low_gen.hint_questions(&converged),
        serve_json(&listener, 200, "text/event-stream", &body)
    );
    let q1 = q1.unwrap();
    assert_eq!(q1.stage, HintStage::Narrowed);
    assert_eq!(q1.questions[0], "밤에 활동하나요?");
    let narrowed_sys = req_med["systemInstruction"]["parts"][0]["text"]
        .as_str()
        .unwrap();
    assert!(!narrowed_sys.contains(&PROMPTS.unnarrowed_hint_rule));
    assert!(!narrowed_sys.contains(&PROMPTS.stalled_hint_rule));
    assert!(!narrowed_sys.contains(&PROMPTS.final_hint_rule));
    assert_eq!(
        req_med["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "MEDIUM"
    );

    let (q2, (_, req_high)) = tokio::join!(
        high_gen.hint_questions(&converged),
        serve_json(&listener, 200, "text/event-stream", &body)
    );
    assert_eq!(q2.unwrap().questions[0], "밤에 활동하나요?");
    assert_eq!(
        req_high["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "HIGH"
    );
}

#[tokio::test]
async fn review_declines_quota_errors_without_retry_or_provider_switch() {
    let (decisions, listener) = crate::decisions::tests::local_client().await;
    let generator = Vertex::local_gemini(&Env::default(), &decisions, &listener);
    let check = crate::game::judgment::PropertyEvidence { candidate: None };
    let (confirmed, _) = tokio::join!(
        generator.review_property(check, Category::Organism, "{}"),
        serve_json(&listener, 429, "application/json", "{}")
    );
    assert_matches!(
        confirmed,
        Err(Error::Http(reqwest::StatusCode::TOO_MANY_REQUESTS))
    );
    let mut stats = String::new();
    generator.write_metrics(&mut stats).unwrap();
    assert!(stats.contains("twentyq_gemini_requests_total 1\n"));
    assert!(stats.contains("twentyq_review_results_total{outcome=\"failed\"} 1\n"));
}

#[tokio::test]
async fn provider_safety_blocks_end_a_review_as_a_policy_violation() {
    for event in [
        json!({"promptFeedback":{"blockReason":"PROHIBITED_CONTENT"}}),
        json!({"candidates":[{"finishReason":"SAFETY"}]}),
        json!({"candidates":[{"finishReason":"PROHIBITED_CONTENT"}]}),
        json!({"candidates":[{"finishReason":"BLOCKLIST"}]}),
        json!({"candidates":[{"finishReason":"SPII"}]}),
    ] {
        let (decisions, listener) = crate::decisions::tests::local_client().await;
        let generator = Vertex::local_gemini(&Env::default(), &decisions, &listener);
        let check = crate::game::judgment::PropertyEvidence { candidate: None };
        let data = format!("data: {event}\n\n");
        let (reviewed, _) = tokio::join!(
            generator.review_property(check, Category::Organism, "{}"),
            serve_json(&listener, 200, "text/event-stream", &data)
        );
        std::assert_matches!(
            reviewed,
            Ok(crate::game::judgment::Resolved::PolicyViolation),
            "{event}"
        );
        let mut stats = String::new();
        generator.write_metrics(&mut stats).unwrap();
        assert!(stats.contains("twentyq_review_results_total{outcome=\"blocked\"} 1\n"));
    }
}

#[tokio::test]
async fn review_times_out_before_the_model_deadline() {
    let (decisions, listener) = crate::decisions::tests::local_client().await;
    let mut generator = Vertex::local_gemini(&Env::default(), &decisions, &listener);
    generator.timeout = Duration::from_millis(30);
    let confirmed = generator
        .review_property(
            crate::game::judgment::PropertyEvidence { candidate: None },
            Category::Organism,
            "{}",
        )
        .await;
    assert_matches!(confirmed, Err(Error::Timeout));
    let mut stats = String::new();
    generator.write_metrics(&mut stats).unwrap();
    assert!(stats.contains("twentyq_review_results_total{outcome=\"timeout\"} 1\n"));
}

#[tokio::test]
async fn hint_uses_the_first_passing_candidate_from_a_single_request() {
    let (client, listener) = local().await;
    let cat = round(topic());
    let passing = json!({"questions":["고양이인가요?","정답 고양이","밤에 활동하나요?"]});
    let (result, _) = tokio::join!(client.hint_questions(&cat), serve(&listener, &passing));
    assert_eq!(result.unwrap().questions, vec!["밤에 활동하나요?"]);
    let rejected = json!({"questions":["고양이인가요?","정답 고양이","야옹이처럼 우나요?"]});
    let (result, _) = tokio::join!(client.hint_questions(&cat), serve(&listener, &rejected));
    assert_matches!(result, Err(Error::InvalidOutput));
    let mut text = String::new();
    client.totals.render(&mut text, "vertex").unwrap();
    assert!(text.contains("twentyq_vertex_requests_total 2\n"));
}

#[tokio::test]
async fn review_scales_max_output_tokens_with_thinking_level() {
    for (level, expected) in [("low", 1024), ("medium", 4096), ("high", 8192)] {
        let (decisions, listener) = crate::decisions::tests::local_client().await;
        let env = Env::from_pairs([("GEMINI_THINKING_LEVEL", level)]);
        let generator = Vertex::local_gemini(&env, &decisions, &listener);
        let output = json!({"status":"play","decision":"예"});
        let body = format!(
            "data: {}\n\n",
            json!({"candidates":[{"content":{"parts":[{"text":output.to_string()}]},"finishReason":"STOP"}]})
        );
        let (answer, (_, request)) = tokio::join!(
            generator.review_property(
                crate::game::judgment::PropertyEvidence { candidate: None },
                Category::Organism,
                "{}"
            ),
            serve_json(&listener, 200, "text/event-stream", &body)
        );
        assert_eq!(
            answer.unwrap(),
            crate::game::judgment::Resolved::Judged(Scale::Yes)
        );
        assert_eq!(request["generationConfig"]["maxOutputTokens"], expected);
    }
}

#[tokio::test]
async fn review_maps_non_play_statuses_rejects_abstain_and_supports_vertex() {
    let (client, listener) = local().await;
    let check = crate::game::judgment::PropertyEvidence { candidate: None };
    for (payload, expected) in [
        (
            json!({"status":"invalid","decision":"아니오"}),
            Ok(crate::game::judgment::Resolved::Invalid),
        ),
        (
            json!({"status":"blocked","decision":"아니오"}),
            Ok(crate::game::judgment::Resolved::PolicyViolation),
        ),
        (
            json!({"status":"research","decision":"아니오"}),
            Ok(crate::game::judgment::Resolved::ResearchRequired),
        ),
        (
            json!({"status":"play","decision":"아니오"}),
            Ok(crate::game::judgment::Resolved::Judged(Scale::No)),
        ),
        (json!({"status":"play","decision":"ABSTAIN"}), Err(())),
    ] {
        let (result, _) = tokio::join!(
            client.review_property(check, Category::Organism, "{}"),
            serve(&listener, &payload)
        );
        assert_eq!(result.map_err(|_| ()), expected);
    }
}

#[tokio::test]
async fn object_status_cannot_settle_a_property_or_award_a_win() {
    use crate::game::judgment::{Consensus, GuessEvidence, PropertyEvidence};

    let (client, listener) = local().await;
    let property = json!({"status":{"play":null},"decision":"예"});
    let (result, _) = tokio::join!(
        client.review_property(
            PropertyEvidence {
                candidate: Some(Scale::Yes)
            },
            Category::Organism,
            "{}"
        ),
        serve(&listener, &property)
    );
    assert_matches!(result, Err(Error::InvalidOutput));
    let votes = GuessEvidence::new([None; 3], 0.9, 0.9, Consensus::default());
    let guess =
        json!({"status":{"play":null},"identity":"ACCEPT","alias":"ACCEPT","boundary":"ACCEPT"});
    let (result, _) = tokio::join!(client.review_guess(votes, "{}"), serve(&listener, &guess));
    assert_matches!(result, Err(Error::InvalidOutput));
}

#[tokio::test]
async fn malformed_stream_records_only_the_latest_reported_usage() {
    let (client, listener) = local().await;
    let data = "data: {\"usageMetadata\":{\"totalTokenCount\":7}}\n\ndata: {\"usageMetadata\":{\"totalTokenCount\":11}}\n\ndata: invalid\n\n";
    let (result, _) = tokio::join!(
        client.send(json!({})),
        serve_json(&listener, 200, "text/event-stream", data),
    );
    assert_matches!(result, Err(Error::InvalidStream));
    let mut text = String::new();
    client.totals.render(&mut text, "vertex").unwrap();
    assert!(text.contains("twentyq_vertex_observed_usage_total 1\n"));
    assert!(text.contains("twentyq_vertex_tokens_total 11\n"));
}

#[tokio::test]
async fn hint_question_is_one_request_capped_by_the_hint_deadline() {
    let (client, listener) = local().await;
    assert!(crate::model::HINT_QUESTION_TIMEOUT < client.timeout);
    let cat = round(topic());
    let stall = async {
        let (_socket, _) = listener.accept().await.unwrap();
        tokio::time::pause();
        tokio::time::advance(crate::model::HINT_QUESTION_TIMEOUT).await;
        std::future::pending::<()>().await;
    };
    let result = tokio::select! {
        result = client.hint_questions(&cat) => result,
        () = stall => unreachable!(),
    };
    assert_matches!(result, Err(Error::Timeout));
}

#[tokio::test]
async fn failed_responses_count_reported_usage_only_for_the_same_response() {
    for (event, expected, failure) in [
        (
            json!({"responseId":"one","promptFeedback":{"blockReason":"SAFETY"},"usageMetadata":{"totalTokenCount":8}}),
            8,
            Error::Blocked,
        ),
        (
            json!({"responseId":"one","candidates":[{"finishReason":"MAX_TOKENS"}],"usageMetadata":{"totalTokenCount":9}}),
            9,
            Error::Truncated,
        ),
        (
            json!({"responseId":"other","usageMetadata":{"totalTokenCount":10}}),
            7,
            Error::InvalidStream,
        ),
        (
            json!({"responseId":"one","usageMetadata":{"totalTokenCount":11}}),
            11,
            Error::InvalidStream,
        ),
    ] {
        let (client, listener) = local().await;
        let first = json!({"responseId":"one","usageMetadata":{"totalTokenCount":7}});
        let data = format!("data: {first}\n\ndata: {event}\n\n");
        let (result, _) = tokio::join!(
            client.send(json!({})),
            serve_json(&listener, 200, "text/event-stream", &data)
        );
        assert_eq!(
            result.expect_err("failed response").to_string(),
            failure.to_string()
        );
        let mut text = String::new();
        client.totals.render(&mut text, "vertex").unwrap();
        assert!(text.contains("twentyq_vertex_observed_usage_total 1\n"));
        assert!(text.contains(&format!("twentyq_vertex_tokens_total {expected}\n")));
    }
}

#[tokio::test]
async fn generated_places_supply_a_typed_scope_to_the_question_judge() {
    let (client, listener) = local().await;
    let mut value = generated("여행자 쉼터");
    value["category"] = json!("place");
    value["details"]["summary"] = json!("여행 중 휴식하는 시설입니다.");
    assert!(matches!(
        topic_from(value.clone()),
        Err(Error::InvalidOutput)
    ));
    value["details"]["place_kind"] = json!("generic");
    let (result, request) = tokio::join!(
        client.select(TopicRequest::Specific(Category::Place), vec![]),
        serve(&listener, &value)
    );
    let place = result.unwrap();
    assert_eq!(place.declared_place_kind(), Some(PlaceKind::Generic));
    let schema = &request["generationConfig"]["responseJsonSchema"];
    let fields = &schema["properties"]["details"]["required"];
    assert!(fields.as_array().unwrap().contains(&json!("place_kind")));
    let mixed = topic_schema(TopicRequest::Default, false);
    let fields = &mixed["properties"]["details"]["required"];
    assert!(!fields.as_array().unwrap().contains(&json!("place_kind")));
    assert_eq!(
        schema["properties"]["details"]["properties"]["place_kind"]["enum"],
        json!(["generic", "specific"])
    );
    assert!(
        request["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .contains("details.place_kind")
    );
    value["details"]["place_kind"] = json!("other");
    assert!(matches!(
        topic_from(value.clone()),
        Err(Error::InvalidOutput)
    ));
    value["details"]["place_kind"] = json!("specific");
    assert_eq!(
        topic_from(value.clone()).unwrap().place_kind(),
        Some(PlaceKind::Specific)
    );
    value["category"] = json!("organism");
    assert!(matches!(topic_from(value), Err(Error::InvalidOutput)));
}

impl Vertex {
    pub(super) async fn send(&self, request: Value) -> Result<String, Error> {
        self.send_with(request, None).await
    }
}
