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
    assert!(header.starts_with("post /v1/projects/local-project/locations/global/publishers/google/models/gemini-3.8-flash:streamgeneratecontent?alt=sse http/1.1"));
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
    let response = json!({"hints":["   ","밤에 눈이 밝습니다."],"thought_signature":""});
    let mut topic = topic();
    topic
        .details
        .insert("source".into(), json!("private-sentinel"));
    let (hint, request) = tokio::join!(client.hint(&topic), serve(&listener, &response));
    assert_eq!(hint.unwrap(), "밤에 눈이 밝습니다.");
    assert!(!request.to_string().contains("private-sentinel"));
    assert!(request.to_string().contains("수염"));
    assert_eq!(
        request["generationConfig"]["responseJsonSchema"]["properties"]["hints"]["maxItems"],
        3
    );
}

#[test]
fn hints_reject_leaks_unknown_fields_and_excess_items() {
    for list in [
        json!([]),
        json!([""]),
        json!(["고 양.이"]),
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
    pub(crate) fn local_gemini(
        env: &Env,
        decisions: &crate::decisions::Decisions,
        listener: &TcpListener,
    ) -> Self {
        let mut generator = Self::for_bot(env, decisions).unwrap();
        assert_eq!(
            generator.endpoint,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.8-flash:streamGenerateContent?alt=sse"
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
        generator.hint(&cat),
        serve_json(&listener, 200, "text/event-stream", &body)
    );
    assert_eq!(hint.unwrap(), "밤에 눈이 밝습니다.");
    assert!(headers.starts_with(
        "post /v1beta/models/gemini-3.8-flash:streamgeneratecontent?alt=sse http/1.1"
    ));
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
        ("CHAT_MODEL", "gemini-3.8-flash"),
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
    let check = crate::decisions::PropertyEvidence {
        candidate: None,
        certain: false,
    };
    let (confirmed, _) = tokio::join!(
        generator.review_property(check, "{}"),
        serve_json(&listener, 429, "application/json", "{}")
    );
    assert!(confirmed.is_none());
    let mut stats = String::new();
    generator.write_metrics(&mut stats).unwrap();
    assert!(stats.contains("twentyq_gemini_requests_total 1\n"));
    assert!(stats.contains("twentyq_review_results_total{outcome=\"failed\"} 1\n"));
    assert!(!mock().supports_review());
}

#[tokio::test]
async fn review_times_out_before_the_model_deadline() {
    let (decisions, listener) = crate::decisions::tests::local_client().await;
    let mut generator = Vertex::local_gemini(&Env::default(), &decisions, &listener);
    generator.timeout = Duration::from_millis(30);
    let confirmed = generator
        .review_property(
            crate::decisions::PropertyEvidence {
                candidate: None,
                certain: false,
            },
            "{}",
        )
        .await;
    assert!(confirmed.is_none());
    let mut stats = String::new();
    generator.write_metrics(&mut stats).unwrap();
    assert!(stats.contains("twentyq_review_results_total{outcome=\"timeout\"} 1\n"));
}
