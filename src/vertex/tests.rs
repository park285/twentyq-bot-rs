use super::*;
use crate::test_http::serve_json;
use google_cloud_auth::credentials::{CredentialsProvider, EntityTag};
use google_cloud_auth::errors::CredentialsError;
use http::{Extensions, HeaderMap, HeaderValue};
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

fn topic() -> Topic {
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

async fn serve(listener: &TcpListener, value: &Value) -> Value {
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
        "MEDIUM"
    );
    assert!(!request.to_string().contains("Google Search is available"));
    request
}

#[tokio::test]
async fn hint_uses_vertex_stream_and_only_returns_indirect_korean_text() {
    let (client, listener) = local().await;
    let response = json!({"hints":["밤에 눈이 밝습니다."],"thought_signature":""});
    let mut topic = topic();
    topic
        .details
        .insert("source".into(), json!("private-sentinel"));
    let (hint, request) = tokio::join!(
        client.hint(&topic, async || Ok::<_, Error>(())),
        serve(&listener, &response)
    );
    assert_eq!(hint.unwrap(), "밤에 눈이 밝습니다.");
    assert!(!request.to_string().contains("private-sentinel"));
    assert!(request.to_string().contains("수염"));
    assert_eq!(
        request["generationConfig"]["responseJsonSchema"]["properties"]["hints"]["maxItems"],
        1
    );
}

#[test]
fn hints_reject_leaks_unknown_fields_and_excess_items() {
    let mut animal = topic();
    animal.name = "개".to_owned();
    assert!(
        hint_from(
            json!({"hints":["날개가 없습니다."],"thought_signature":""}),
            &animal
        )
        .is_ok()
    );
    for list in [
        json!([]),
        json!([""]),
        json!(["고 양.이"]),
        json!(["초성은 ㄱㅇㅇ입니다."]),
        json!(["하나", "둘"]),
        json!(["야옹이입니다."]),
        json!(["수염이 있죠."]),
        json!(["hint"]),
        json!(["하나", "둘", "셋", "넷"]),
    ] {
        assert!(hint_from(json!({"hints":list,"thought_signature":""}), &topic()).is_err());
    }
    assert!(
        hint_from(
            json!({"hints":["밤에 활동합니다"],"thought_signature":"","target":"고양이"}),
            &topic()
        )
        .is_err()
    );
}

#[test]
fn single_char_hint_filter_catches_particles_and_skips_counters() {
    let check = |name: &str, text: &str| {
        let mut item = topic();
        item.name = name.to_owned();
        hint_from(json!({"hints":[text],"thought_signature":""}), &item).is_ok()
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
    for (kind, max) in [("aliases", 4), ("attributes", 6), ("avoid_hints", 3)] {
        let mut generated = generated("갈매기");
        generated["details"][kind] = json!(vec!["사례"; max]);
        assert!(topic_from(generated.clone()).is_ok());
        generated["details"][kind] = json!(vec!["사례"; max + 1]);
        assert!(matches!(topic_from(generated), Err(Error::InvalidOutput)));
    }
}

fn generated(name: &str) -> Value {
    json!({"name":name,"category":"organism","details":{"summary":"생물입니다.","attributes":[],"aliases":[],"avoid_hints":[]}})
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
    assert_eq!(topic.unwrap().name, "갈매기");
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
        let mut generator = Self::for_bot(env, decisions).unwrap();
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
    let hints = json!({"hints":["밤에 눈이 밝습니다."],"thought_signature":""});
    let value = json!({"candidates":[{"content":{"parts":[{"text":hints.to_string()}]},"finishReason":"STOP"}]});
    let body = format!("data: {value}\n\n");
    let cat = topic();
    let (hint, (headers, request)) = tokio::join!(
        generator.hint(&cat, async || Ok::<_, Error>(())),
        serve_json(&listener, 200, "text/event-stream", &body)
    );
    assert_eq!(hint.unwrap(), "밤에 눈이 밝습니다.");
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
    assert!(metrics.contains("twentyq_gemini_requests_total 1"));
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
            Vertex::for_bot(&Env::from_pairs([pair]), &decisions),
            Err(Error::Config)
        ));
    }
    let direct = Env::from_pairs([
        ("LLM_PROVIDER", "gemini"),
        ("CHAT_MODEL", "gemini-helium"),
        ("GEMINI_THINKING_LEVEL", "high"),
    ]);
    let generator = Vertex::for_bot(&direct, &decisions).unwrap();
    assert_eq!(generator.backend.thinking(), "HIGH");
    let vertex = Env::from_pairs([("LLM_PROVIDER", "vertex")]);
    assert!(matches!(
        Vertex::for_bot(&vertex, &decisions),
        Err(Error::Auth)
    ));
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
    assert!(matches!(
        confirmed,
        Err(Error::Http(reqwest::StatusCode::TOO_MANY_REQUESTS))
    ));
    let mut stats = String::new();
    generator.write_metrics(&mut stats).unwrap();
    assert!(stats.contains("twentyq_gemini_requests_total 1\n"));
    assert!(stats.contains("twentyq_review_results_total{outcome=\"failed\"} 1\n"));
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
    assert!(matches!(confirmed, Err(Error::Timeout)));
    let mut stats = String::new();
    generator.write_metrics(&mut stats).unwrap();
    assert!(stats.contains("twentyq_review_results_total{outcome=\"timeout\"} 1\n"));
}

#[tokio::test]
async fn hint_retries_once_when_first_output_leaks_the_target() {
    let (client, listener) = local().await;
    let first = json!({"hints":["고양이는 귀엽습니다."],"thought_signature":""});
    let second = json!({"hints":["밤에 활동합니다."],"thought_signature":""});
    let cat = topic();
    let serve_both = async {
        serve(&listener, &first).await;
        serve(&listener, &second).await;
    };
    let (result, ()) = tokio::join!(client.hint(&cat, async || Ok::<_, Error>(())), serve_both);
    assert_eq!(result.unwrap(), "밤에 활동합니다.");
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
            crate::game::judgment::Resolved::Judged(crate::game::Scale::Yes)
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
            Ok(crate::game::judgment::Resolved::Judged(
                crate::game::Scale::No,
            )),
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
async fn malformed_stream_records_only_the_latest_reported_usage() {
    let (client, listener) = local().await;
    let data = "data: {\"usageMetadata\":{\"totalTokenCount\":7}}\n\ndata: {\"usageMetadata\":{\"totalTokenCount\":11}}\n\ndata: invalid\n\n";
    let (result, _) = tokio::join!(
        client.send(json!({})),
        serve_json(&listener, 200, "text/event-stream", data),
    );
    assert!(matches!(result, Err(Error::InvalidStream)));
    let mut text = String::new();
    client.totals.render(&mut text, "vertex").unwrap();
    assert!(text.contains("twentyq_vertex_observed_usage_total 1\n"));
    assert!(text.contains("twentyq_vertex_tokens_total 11\n"));
}

#[tokio::test]
async fn hint_deadline_includes_the_ownership_check_before_retry() {
    let (client, listener) = local().await;
    let first = json!({"hints":["고양이는 귀엽습니다."],"thought_signature":""});
    let cat = topic();
    let wait = async || {
        tokio::time::pause();
        tokio::time::advance(client.timeout).await;
        Ok::<_, Error>(())
    };
    let (result, _) = tokio::join!(client.hint(&cat, wait), serve(&listener, &first));
    assert!(matches!(result, Err(Error::Timeout)));
    let mut text = String::new();
    client.totals.render(&mut text, "vertex").unwrap();
    assert!(text.contains("twentyq_vertex_requests_total 1\n"));
}

#[tokio::test]
async fn failed_responses_count_reported_usage_only_for_the_same_response() {
    for (event, expected) in [
        (
            json!({"responseId":"one","promptFeedback":{"blockReason":"SAFETY"},"usageMetadata":{"totalTokenCount":8}}),
            8,
        ),
        (
            json!({"responseId":"one","candidates":[{"finishReason":"MAX_TOKENS"}],"usageMetadata":{"totalTokenCount":9}}),
            9,
        ),
        (
            json!({"responseId":"other","usageMetadata":{"totalTokenCount":10}}),
            7,
        ),
        (
            json!({"responseId":"one","usageMetadata":{"totalTokenCount":11}}),
            11,
        ),
    ] {
        let (client, listener) = local().await;
        let first = json!({"responseId":"one","usageMetadata":{"totalTokenCount":7}});
        let data = format!("data: {first}\n\ndata: {event}\n\n");
        let (result, _) = tokio::join!(
            client.send(json!({})),
            serve_json(&listener, 200, "text/event-stream", &data)
        );
        assert!(matches!(result, Err(Error::InvalidStream)));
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
    let mixed = topic_schema(TopicRequest::Default);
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
