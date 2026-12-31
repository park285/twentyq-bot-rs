use super::super::WEBHOOK_KEY;
use super::*;
use crate::test_http::{read_request, serve_json};
use envutil::SecretString;

pub(super) async fn external_bot(store: &Arc<Store>, provider: &str) -> (Bot, TcpListener) {
    let (model, key) = match provider {
        "openai" => ("gpt-test", "OPENAI_API_KEY"),
        "anthropic" => ("claude-test", "ANTHROPIC_API_KEY"),
        _ => panic!("unexpected provider"),
    };
    let env = Env::from_pairs([
        ("TOPIC_PROVIDER", provider),
        ("TOPIC_MODEL", model),
        (key, "local"),
    ]);
    let (decisions, listener) = local_client().await;
    let vertex = Vertex::local_topics(&env, &decisions, &listener);
    let game = Bot::new(Arc::clone(store), &env, Models { decisions, vertex }).unwrap();
    (game, listener)
}

pub(super) async fn start(store: &Arc<Store>, id: &str, text: &str) {
    let webhook = store
        .fixture_webhook("/20q", &SecretString::new(WEBHOOK_KEY.into()))
        .unwrap();
    let request = signed(&message(id, text), id);
    assert_eq!(webhook.handle(request).await, StatusCode::OK);
}

pub(super) fn metrics(game: &Bot) -> String {
    let mut text = String::new();
    game.write_metrics(&mut text).unwrap();
    text
}

pub(super) async fn respond(game: &Bot, listener: &TcpListener, body: &str) -> (String, Value) {
    let mut work = std::pin::pin!(game.inbox_once(budget()));
    let request = tokio::select! {
        result = &mut work => panic!("start settled without a topic request: {result:?}"),
        request = serve_json(listener, 200, "application/json", body) => request,
    };
    assert_eq!(work.await.unwrap(), Progress::Completed);
    request
}

#[tokio::test]
async fn explicit_provider_replaces_only_a_new_unrestricted_or_parent_category_draw() {
    let topic = json!({"name":"노을빛바다새", "category":"organism", "details":{
        "summary":"바다에서 먹이를 찾는 새입니다.", "attributes":[], "aliases":[], "place_kind":null
    }})
    .to_string();
    for (provider, command, path, body, requested) in [
        (
            "openai",
            "/20q 시작",
            "/v1/responses",
            json!({
                "status":"completed", "output":[
                    {"type":"message", "phase":"commentary", "content":[{"type":"output_text","text":"확인 중"}]},
                    {"type":"message", "phase":"final_answer", "content":[{"type":"output_text","text":topic}]}
                ], "usage":{"input_tokens":2,"output_tokens":5}
            }),
            "",
        ),
        (
            "anthropic",
            "/20q 시작 생물",
            "/v1/messages",
            json!({
                "type":"message", "role":"assistant", "stop_reason":"end_turn",
                "content":[{"type":"text","text":topic}],
                "usage":{"input_tokens":2,"output_tokens":5,"cache_creation_input_tokens":null,
                    "cache_read_input_tokens":null,"output_tokens_details":null}
            }),
            "organism",
        ),
    ] {
        let (_temp, store) = setup().await;
        let (game, listener) = external_bot(&store, provider).await;
        start(&store, "first", command).await;
        let (headers, request) = respond(&game, &listener, &body.to_string()).await;
        assert!(headers.starts_with(&format!("post {path} ")));
        let input = if provider == "openai" {
            &request["input"]
        } else {
            &request["messages"][0]["content"]
        };
        let args: Value = serde_json::from_str(input.as_str().unwrap()).unwrap();
        assert_eq!(args["requested_category"], requested);
        assert_eq!(args["excluded_categories"], json!(["movie"]));
        assert!(reply(&store, "first", "reply").await.contains("생물"));
        start(&store, "first", command).await;
        assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
        start(&store, "resume", "/20q 시작 영화").await;
        assert_eq!(
            game.inbox_once(budget()).await.unwrap(),
            Progress::Completed
        );
        let round = store
            .round(SCOPE.into(), "user".into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(round.topic.name, "노을빛바다새");
        assert_eq!(
            round.topic.details["summary"],
            "바다에서 먹이를 찾는 새입니다."
        );
        assert!(reply(&store, "resume", "reply").await.contains("생물"));
        let stats = metrics(&game);
        assert!(stats.contains(&format!("twentyq_{provider}_requests_total 1\n")));
        assert!(stats.contains(&format!("twentyq_{provider}_output_tokens_total 5\n")));
        assert!(stats.contains("twentyq_gemini_requests_total 0\n"));
    }
}

#[tokio::test]
async fn group_or_invalid_category_uses_the_catalog_without_a_paid_request() {
    for command in [
        "/20q 시작 생물 동물",
        "/20q 시작 음식 동물",
        "/20q 시작 음식 → 없는분류",
        "/20q 시작 음식 없는분류",
        "/20q 시작 없는분류 음식",
        "/20q 시작 생물 없는분류 음식",
        "/20q 시작 표현 없는분류",
        "/20q 시작 영화 속담",
        "/20q 시작 생물 속담 음식",
        "/20q 시작 MOVIE → 식재료",
        "/20q 시작 한국 영화",
    ] {
        let (_temp, store) = setup().await;
        let (game, listener) = external_bot(&store, "anthropic").await;
        start(&store, "start", command).await;
        tokio::select! {
            result = game.inbox_once(budget()) => assert_eq!(result.unwrap(), Progress::Completed),
            _ = listener.accept() => panic!("unexpected provider request for {command}"),
        }
        let round = store
            .round(SCOPE.into(), "user".into())
            .await
            .unwrap()
            .unwrap();
        assert!(round.topic.subcategory().is_some());
        match command {
            "/20q 시작 생물 동물" => assert_eq!(round.topic.subcategory(), Some("동물")),
            "/20q 시작 한국 영화" => assert_eq!(round.topic.subcategory(), Some("한국 영화")),
            "/20q 시작 음식 → 없는분류" => assert_eq!(round.topic.category.key(), "food"),
            _ => {}
        }
        assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
        assert!(metrics(&game).contains("twentyq_anthropic_requests_total 0\n"));
    }
}

const REFUSAL: &str = r#"{"status":"completed","output":[{"type":"message","content":[{"type":"refusal"}]}],"usage":{"input_tokens":6,"output_tokens":0}}"#;

#[tokio::test]
async fn broad_aliases_and_complete_category_lists_allow_one_paid_draw() {
    for (command, allowed) in [
        ("/20q 시작 ORGANISM", &["organism"][..]),
        ("/20q 시작 일상 사물", &["object"][..]),
        ("/20q 시작 표현", &["idiom_proverb"][..]),
        ("/20q 시작 사자성어 / 속담", &["idiom_proverb"][..]),
        ("/20q 시작 생물 FOOD", &["organism", "food"][..]),
    ] {
        let (_temp, store) = setup().await;
        let (game, listener) = external_bot(&store, "openai").await;
        start(&store, "draw", command).await;
        let (_, request) = respond(&game, &listener, REFUSAL).await;
        let args: Value = serde_json::from_str(request["input"].as_str().unwrap()).unwrap();
        assert!(allowed.contains(&args["requested_category"].as_str().unwrap()));
        assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
        assert!(metrics(&game).contains("twentyq_openai_requests_total 1\n"));
    }
}

#[tokio::test]
async fn refused_start_charges_only_reported_usage_and_never_substitutes_a_catalog_topic() {
    let (_temp, store) = setup().await;
    let (game, listener) = external_bot(&store, "openai").await;
    start(&store, "refused", "/20q 시작").await;
    respond(&game, &listener, REFUSAL).await;
    assert!(
        store
            .round(SCOPE.into(), "user".into())
            .await
            .unwrap()
            .is_none()
    );
    let stats = metrics(&game);
    assert!(stats.contains("twentyq_openai_requests_total 1\n"));
    assert!(stats.contains("twentyq_openai_input_tokens_total 6\n"));
    assert!(stats.contains("twentyq_openai_observed_usage_total 1\n"));
    assert!(stats.contains("twentyq_gemini_requests_total 0\n"));
    assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
}

#[tokio::test]
async fn interrupted_external_start_is_quarantined_without_a_second_request() {
    let (_temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, listener) = external_bot(&store, "anthropic").await;
    start(&store, "interrupted", "/20q 시작 생물").await;
    let provider = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (headers, _) = read_request(&mut socket).await;
        assert!(headers.starts_with("post /v1/messages "));
        socket
    };
    let _socket = tokio::select! {
        result = game.inbox_once(budget()) => panic!("start returned prematurely: {result:?}"),
        socket = provider => socket,
    };
    assert!(metrics(&game).contains("twentyq_anthropic_requests_total 1\n"));
    store.clock.millis.fetch_add(30_001, Ordering::Relaxed);
    let (restarted, listener) = external_bot(&store, "openai").await;
    tokio::select! {
        result = restarted.inbox_once(budget()) => assert_eq!(result.unwrap(), Progress::Quarantined),
        _ = listener.accept() => panic!("recovery invoked a different provider"),
    }
    assert_eq!(
        restarted.inbox_once(budget()).await.unwrap(),
        Progress::Idle
    );
    assert!(metrics(&restarted).contains("twentyq_openai_requests_total 0\n"));
    assert!(
        store
            .round(SCOPE.into(), "user".into())
            .await
            .unwrap()
            .is_none()
    );
}
