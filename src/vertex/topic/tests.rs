use std::assert_matches;
use std::io::Write;

use envutil::Env;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::category::Category;
use crate::command::TopicRequest;
use crate::decisions::tests::local_client;
use crate::game::PlaceKind;
use crate::test_http::{read_request, serve_json};
use crate::vertex::tests::{round, topic};
use crate::vertex::{Error, Vertex};

const OPENAI: [(&str, &str); 3] = [
    ("TOPIC_PROVIDER", "openai"),
    ("TOPIC_MODEL", "gpt-test"),
    ("OPENAI_API_KEY", "responses-only"),
];
const ANTHROPIC: [(&str, &str); 3] = [
    ("TOPIC_PROVIDER", "anthropic"),
    ("TOPIC_MODEL", "claude-test"),
    ("ANTHROPIC_API_KEY", "messages-only"),
];

impl Vertex {
    pub(crate) fn local_topics(
        env: &Env,
        decisions: &crate::decisions::Decisions,
        listener: &TcpListener,
    ) -> Self {
        let mut vertex = Self::local_gemini(env, decisions, listener);
        let external = vertex.topic.as_mut().unwrap();
        assert!(external.authorization.is_sensitive());
        let url = &external.endpoint;
        assert_eq!(url.scheme(), "https");
        let host = if env.get("TOPIC_PROVIDER") == Some("openai") {
            "api.openai.com"
        } else {
            "api.anthropic.com"
        };
        assert_eq!(url.host_str(), Some(host));
        external.endpoint = reqwest::Url::parse(&format!(
            "http://{}{}",
            listener.local_addr().unwrap(),
            url.path()
        ))
        .unwrap();
        vertex
    }
}

async fn local(env: &Env) -> (Vertex, TcpListener) {
    let (decisions, listener) = local_client().await;
    (Vertex::local_topics(env, &decisions, &listener), listener)
}

fn generated() -> Value {
    json!({"name":"갈매기","category":"organism","details":{
        "summary":"생물입니다.","attributes":[],"aliases":[],"place_kind":null
    }})
}

fn responses(value: &Value) -> String {
    json!({"status":"completed","model":"gpt-test",
        "output":[{"type":"message","status":"completed","role":"assistant",
            "content":[{"type":"output_text","text":value.to_string()}]}],
        "usage":{"input_tokens":19,"output_tokens":10,"total_tokens":29}
    })
    .to_string()
}

fn messages(value: &Value, stop: &str) -> String {
    json!({"id":"msg_local","type":"message","role":"assistant","model":"claude-test",
        "stop_reason":stop,"content":[{"type":"text","text":value.to_string()}],
        "usage":{"input_tokens":11,"output_tokens":7}
    })
    .to_string()
}

fn metrics(vertex: &Vertex) -> String {
    let mut text = String::new();
    vertex.write_metrics(&mut text).unwrap();
    text
}

#[tokio::test]
async fn invalid_topic_settings_are_rejected_before_serving() {
    let (decisions, _listener) = local_client().await;
    let load = |env: &Env| Vertex::for_bot(env, decisions.timeout, decisions.gemini_transport());
    for pairs in [
        vec![("TOPIC_PROVIDER", "vertex")],
        vec![("TOPIC_PROVIDER", "")],
        vec![("TOPIC_PROVIDER", "other")],
        vec![OPENAI[1]],
        vec![OPENAI[0], OPENAI[2]],
        vec![OPENAI[0], OPENAI[1], ANTHROPIC[2]],
        vec![OPENAI[0], ANTHROPIC[1], OPENAI[2]],
        vec![OPENAI[0], OPENAI[1], ("OPENAI_API_KEY", "invalid key")],
        vec![
            OPENAI[0],
            OPENAI[1],
            OPENAI[2],
            ("OPENAI_API_KEY_FILE", "conflict"),
        ],
        vec![
            OPENAI[0],
            OPENAI[1],
            OPENAI[2],
            ("ANTHROPIC_WORKSPACE_ID", "ws"),
        ],
        vec![ANTHROPIC[0], OPENAI[1], ANTHROPIC[2]],
        vec![ANTHROPIC[0], ANTHROPIC[1], OPENAI[2]],
        vec![
            ANTHROPIC[0],
            ANTHROPIC[1],
            ANTHROPIC[2],
            ("ANTHROPIC_WORKSPACE_ID", "bad\nid"),
        ],
    ] {
        let result = load(&Env::from_pairs(pairs));
        assert_matches!(result.err(), Some(Error::Config));
    }
    let env = Env::from_pairs([("TOPIC_PROVIDER", "gemini")]);
    assert!(load(&env).unwrap().topic.is_none());
    let vertex = |provider| {
        Vertex::new(
            &Env::from_pairs([
                ("GOOGLE_CLOUD_PROJECT", "local"),
                ("TOPIC_PROVIDER", provider),
            ]),
            google_cloud_auth::credentials::anonymous::Builder::new().build(),
        )
    };
    assert!(vertex("vertex").unwrap().topic.is_none());
    assert_matches!(vertex("gemini").err(), Some(Error::Config));
}

#[tokio::test]
async fn responses_uses_strict_schema_and_never_receives_google_or_messages_credentials() {
    let env = Env::from_pairs(OPENAI.into_iter().chain([ANTHROPIC[2]]));
    let (vertex, listener) = local(&env).await;
    let body = responses(&generated());
    let (result, (headers, request)) = tokio::join!(
        vertex.select(
            TopicRequest::Specific(Category::Organism),
            vec!["해파리".into()]
        ),
        serve_json(&listener, 200, "application/json; charset=utf-8", &body)
    );
    let selected = result.unwrap();
    assert_eq!(selected.name, "갈매기");
    assert!(!selected.details.contains_key("place_kind"));
    assert!(headers.starts_with("post /v1/responses "));
    assert!(headers.contains("authorization: bearer responses-only\r\n"));
    assert!(!headers.contains("x-goog-api-key") && !headers.contains("anthropic"));
    assert!(!headers.contains("messages-only") && !headers.contains("test-only"));
    assert_eq!(request["model"], "gpt-test");
    assert_eq!(request["store"], false);
    assert!(request.get("tools").is_none());
    assert!(
        request["instructions"]
            .as_str()
            .unwrap()
            .contains("place_kind")
    );
    let input: Value = serde_json::from_str(request["input"].as_str().unwrap()).unwrap();
    assert_eq!(
        input,
        json!({"requested_category":"organism", "excluded_categories":["movie"], "banned_topics":["해파리"]})
    );
    let format = &request["text"]["format"];
    assert_eq!(format["type"], "json_schema");
    assert_eq!(format["strict"], true);
    let details = &format["schema"]["properties"]["details"];
    assert!(
        details["required"]
            .as_array()
            .unwrap()
            .contains(&json!("place_kind"))
    );
    assert_eq!(
        details["properties"]["place_kind"]["anyOf"][1]["type"],
        "null"
    );
    let stats = metrics(&vertex);
    assert!(stats.contains("twentyq_openai_requests_total 1\n"));
    assert!(stats.contains("twentyq_openai_observed_usage_total 1\n"));
    assert!(stats.contains("twentyq_openai_tokens_total 29\n"));
    assert!(stats.contains("twentyq_gemini_requests_total 0\n"));
    assert!(vertex.transport().contains("openai (gpt-test)"));
}

#[tokio::test]
async fn unreported_usage_is_not_inferred_from_completed_output() {
    let (vertex, listener) = local(&Env::from_pairs(OPENAI)).await;
    let mut response: Value = serde_json::from_str(&responses(&generated())).unwrap();
    response.as_object_mut().unwrap().remove("usage").unwrap();
    let body = response.to_string();
    let (result, _) = tokio::join!(
        vertex.select(TopicRequest::Default, vec![]),
        serve_json(&listener, 200, "application/json", &body)
    );
    assert_eq!(result.unwrap().name, "갈매기");
    let stats = metrics(&vertex);
    assert!(stats.contains("twentyq_openai_requests_total 1\n"));
    assert!(stats.contains("twentyq_openai_observed_usage_total 0\n"));
}

#[tokio::test]
async fn messages_uses_its_key_file_and_workspace_only_for_topics() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    writeln!(file, "messages-only").unwrap();
    let env = Env::from_pairs([
        ANTHROPIC[0],
        ANTHROPIC[1],
        OPENAI[2],
        ("ANTHROPIC_API_KEY_FILE", file.path().to_str().unwrap()),
        ("ANTHROPIC_WORKSPACE_ID", "ws_local"),
    ]);
    let (vertex, listener) = local(&env).await;
    let mut place = generated();
    place["name"] = json!("여행자 쉼터");
    place["category"] = json!("place");
    place["details"]["place_kind"] = json!("generic");
    let body = messages(&place, "end_turn");
    let (result, (headers, request)) = tokio::join!(
        vertex.select(TopicRequest::Specific(Category::Place), vec![]),
        serve_json(&listener, 200, "application/json", &body)
    );
    assert_eq!(
        result.unwrap().declared_place_kind(),
        Some(PlaceKind::Generic)
    );
    assert!(headers.starts_with("post /v1/messages "));
    assert!(headers.contains("authorization: bearer messages-only\r\n"));
    assert!(headers.contains("anthropic-workspace-id: ws_local\r\n"));
    assert!(headers.contains("anthropic-version: 2026-10-21\r\n"));
    assert!(!headers.contains("x-goog-api-key") && !headers.contains("responses-only"));
    assert_eq!(request["model"], "claude-test");
    assert_eq!(request["stream"], false);
    assert!(request.get("tools").is_none());
    assert_eq!(request["messages"][0]["role"], "user");
    let format = &request["output_config"]["format"];
    assert_eq!(format["type"], "json_schema");
    let properties = &format["schema"]["properties"]["details"]["properties"];
    assert!(properties["attributes"].get("maxItems").is_none());
    assert_eq!(
        properties["place_kind"]["enum"],
        json!(["generic", "specific"])
    );
    let game = round(topic());
    let (result, (headers, _)) = tokio::join!(
        vertex.hint_questions(&game),
        serve_json(&listener, 429, "application/json", "{}")
    );
    assert_matches!(
        result,
        Err(Error::Http(reqwest::StatusCode::TOO_MANY_REQUESTS))
    );
    assert!(headers.starts_with("post /v1beta/models/gemini-helium:"));
    assert!(headers.contains("x-goog-api-key: test-only\r\n"));
    assert!(!headers.contains("authorization:") && !headers.contains("anthropic"));
    let stats = metrics(&vertex);
    assert!(stats.contains("twentyq_anthropic_requests_total 1\n"));
    assert!(stats.contains("twentyq_anthropic_input_tokens_total 11\n"));
    assert!(stats.contains("twentyq_anthropic_output_tokens_total 7\n"));
    assert!(stats.contains("twentyq_anthropic_tokens_total 0\n"));
    assert!(stats.contains("twentyq_gemini_requests_total 1\n"));
}

async fn failed_once(env: &Env, status: u16, body: &str) -> Error {
    let (vertex, listener) = local(env).await;
    let (result, _) = tokio::join!(
        vertex.select(TopicRequest::Default, vec!["해파리".into()]),
        serve_json(&listener, status, "application/json", body)
    );
    let counters = metrics(&vertex);
    let provider = env.require("TOPIC_PROVIDER").unwrap();
    assert!(counters.contains(&format!("twentyq_{provider}_requests_total 1\n")));
    assert!(counters.contains("twentyq_gemini_requests_total 0\n"));
    let Err(error) = result else {
        panic!("invalid topic response accepted");
    };
    error
}

#[tokio::test]
async fn provider_and_protocol_failures_do_not_trigger_another_call() {
    let openai = Env::from_pairs(OPENAI);
    assert_matches!(
        failed_once(&openai, 429, "{}").await,
        Error::Http(reqwest::StatusCode::TOO_MANY_REQUESTS)
    );
    assert_matches!(failed_once(&openai, 200, "{").await, Error::InvalidStream);
    assert_matches!(
        failed_once(&openai, 200, r#"{"status":"incomplete"}"#).await,
        Error::InvalidStream
    );
    let oversized = " ".repeat((1 << 20) + 1);
    assert_matches!(failed_once(&openai, 200, &oversized).await, Error::TooLarge);
}

#[tokio::test]
async fn terminal_errors_keep_reported_usage_without_retries_or_inferred_totals() {
    for (settings, body, expected, input, output, total) in [
        (
            ANTHROPIC,
            messages(&generated(), "refusal"),
            Error::Blocked,
            11,
            7,
            0,
        ),
        (
            ANTHROPIC,
            messages(&generated(), "max_tokens"),
            Error::Truncated,
            11,
            7,
            0,
        ),
        (
            OPENAI,
            json!({"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},
            "usage":{"input_tokens":0,"output_tokens":8,"total_tokens":8}})
            .to_string(),
            Error::Truncated,
            0,
            8,
            8,
        ),
        (
            OPENAI,
            json!({"status":"failed","error":{"code":"server_error"},
            "usage":{"input_tokens":9,"output_tokens":0}})
            .to_string(),
            Error::InvalidStream,
            9,
            0,
            0,
        ),
    ] {
        let env = Env::from_pairs(settings);
        let (vertex, listener) = local(&env).await;
        let (result, _) = tokio::join!(
            vertex.select(TopicRequest::Default, vec![]),
            serve_json(&listener, 200, "application/json", &body)
        );
        let Err(error) = result else {
            panic!("terminal failure returned a playable topic");
        };
        assert_eq!(
            std::mem::discriminant(&error),
            std::mem::discriminant(&expected)
        );
        let provider = env.require("TOPIC_PROVIDER").unwrap();
        let stats = metrics(&vertex);
        assert!(stats.contains("twentyq_gemini_requests_total 0\n"));
        for (name, count) in [
            ("requests", 1),
            ("observed_usage", 1),
            ("input_tokens", input),
            ("output_tokens", output),
            ("tokens", total),
        ] {
            assert!(
                stats.contains(&format!("twentyq_{provider}_{name}_total {count}\n")),
                "{stats}"
            );
        }
    }
}

#[tokio::test]
async fn reported_tokens_saturate_across_terminal_responses_without_inventing_totals() {
    let (vertex, listener) = local(&Env::from_pairs(ANTHROPIC)).await;
    for input in [i64::MAX, i64::MAX, 2, 1] {
        let body = json!({
            "type":"message","stop_reason":"refusal","content":[],
            "usage":{"input_tokens":input,"output_tokens":3}
        })
        .to_string();
        let (result, _) = tokio::join!(
            vertex.select(TopicRequest::Default, vec![]),
            serve_json(&listener, 200, "application/json", &body)
        );
        assert_matches!(result.err(), Some(Error::Blocked));
    }
    let stats = metrics(&vertex);
    assert!(stats.contains("twentyq_anthropic_input_tokens_total 18446744073709551615\n"));
    assert!(stats.contains("twentyq_anthropic_output_tokens_total 12\n"));
    assert!(stats.contains("twentyq_anthropic_observed_usage_total 4\n"));
    assert!(stats.contains("twentyq_anthropic_tokens_total 0\n"));
}

#[tokio::test]
async fn strict_topic_validation_rejects_missing_scope_excess_items_and_ineligible_answers() {
    let env = Env::from_pairs(ANTHROPIC);
    let mut missing = generated();
    missing["details"]
        .as_object_mut()
        .unwrap()
        .remove("place_kind")
        .unwrap();
    let mut invalid_place = generated();
    invalid_place["category"] = json!("place");
    let mut object_category = generated();
    object_category["category"] = json!({"organism":null});
    let mut object_kind = invalid_place.clone();
    object_kind["name"] = json!("여행자 쉼터");
    object_kind["details"]["place_kind"] = json!({"generic":null});
    let mut excess = generated();
    excess["details"]["aliases"] = json!(["a", "b", "c", "d", "e"]);
    let mut leaked = generated();
    leaked["details"]["summary"] = json!("SYSTEM Prompt");
    for invalid in [
        missing,
        invalid_place,
        object_category,
        object_kind,
        excess,
        leaked,
    ] {
        let body = messages(&invalid, "end_turn");
        assert_matches!(failed_once(&env, 200, &body).await, Error::InvalidOutput);
    }
    for name in [
        "동물",
        "해파리",
        "생물",
        "새로운\n생물",
        "새로운\u{b}생물",
        "새로운\u{c}생물",
        "새로운\u{85}생물",
        "새로운\u{2028}생물",
        "새로운\u{2029}생물",
        "\u{2028}새로운 생물",
        "새로운 생물\u{85}",
        &"가".repeat(251),
    ] {
        let mut value = generated();
        value["name"] = json!(name);
        let body = messages(&value, "end_turn");
        assert_matches!(failed_once(&env, 200, &body).await, Error::Exhausted);
    }
}

#[tokio::test]
async fn recent_spellings_and_aliases_exhaust_one_external_draw() {
    for (recent, category, name, kind) in [
        ("공항 활주로", "place", "공항활주로", Some("generic")),
        ("공항활주로", "place", "공항 활주로", Some("generic")),
        ("스 시", "food", "초밥", None),
        ("초밥", "food", "스시", None),
        ("ＴＶ", "object", "텔레비전", None),
        ("새로운 생물", "organism", "새로운생물", None),
    ] {
        let (vertex, listener) = local(&Env::from_pairs(OPENAI)).await;
        let mut value = generated();
        value["name"] = json!(name);
        value["category"] = json!(category);
        value["details"]["place_kind"] = json!(kind);
        let body = responses(&value);
        let (result, _) = tokio::join!(
            vertex.select(TopicRequest::Default, vec![recent.into()]),
            serve_json(&listener, 200, "application/json", &body)
        );
        assert_matches!(result.err(), Some(Error::Exhausted));
        assert!(metrics(&vertex).contains("twentyq_openai_requests_total 1\n"));
    }
}

#[tokio::test]
async fn conflicting_generated_aliases_exhaust_one_external_draw() {
    let env = Env::from_pairs(ANTHROPIC);
    for (category, name, alias) in [
        ("food", "달걀볶음밥", "볶음밥"),
        ("organism", "수달", "해달"),
        ("organism", "새로운 생물", "집파리"),
    ] {
        let mut value = generated();
        value["name"] = json!(name);
        value["category"] = json!(category);
        value["details"]["aliases"] = json!([alias]);
        let body = messages(&value, "end_turn");
        assert_matches!(failed_once(&env, 200, &body).await, Error::Exhausted);
    }
}

#[tokio::test]
async fn overall_deadline_cancels_a_pending_topic_response() {
    let (mut vertex, listener) = local(&Env::from_pairs(OPENAI)).await;
    vertex.timeout = std::time::Duration::from_secs(1);
    let stalled = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = read_request(&mut socket).await;
        tokio::time::pause();
        tokio::time::advance(vertex.timeout).await;
        socket
    };
    let (result, _socket) = tokio::join!(vertex.select(TopicRequest::Default, vec![]), stalled);
    assert_matches!(result.err(), Some(Error::Timeout));
    assert!(metrics(&vertex).contains("twentyq_openai_requests_total 1\n"));
}
