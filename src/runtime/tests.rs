use bytes::Bytes;
use http::{Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use iris_client::{self as sdk, webhooksign};
use serde_json::{Value, json};
use std::assert_matches;
use std::net::SocketAddr;
use std::path::Path;
use tokio::sync::mpsc;

use super::*;
use crate::{
    bot,
    decisions::{
        self,
        tests::{local_client, property, serve as decide},
    },
};

mod api;
mod replay;
mod review_e2e;
mod shutdown;
mod tls;

const PROFILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/worker-profile.json"
);
const WEBHOOK: &str = "local-test-only-hmac-key";

fn settings(dir: &Path, peer: SocketAddr) -> Env {
    test_settings(dir, peer, true)
}

fn test_settings(dir: &Path, peer: SocketAddr, review: bool) -> Env {
    service_settings(dir, peer, review, false)
}

fn service_settings(dir: &Path, peer: SocketAddr, review: bool, capture: bool) -> Env {
    let root = dir.to_str().unwrap();
    Env::from_pairs([
        ("STACK_WORKER_PROFILE_FILE", PROFILE.to_owned()),
        ("TWENTYQ_COMMAND_PREFIX", "/스자".into()),
        ("TWENTYQ_DECISION_REVIEW_ENABLED", review.to_string()),
        ("TWENTYQ_REPLAY_CAPTURE", capture.to_string()),
        ("TWENTYQ_IRIS_BASE_URL", format!("https://{peer}")),
        ("TWENTYQ_IRIS_H3_CA_FILE", format!("{root}/ca.pem")),
        ("TWENTYQ_IRIS_H3_SERVER_NAME", "localhost".into()),
        ("TWENTYQ_H3_CERT_FILE", format!("{root}/cert.pem")),
        ("TWENTYQ_H3_KEY_FILE", format!("{root}/key.pem")),
        ("TWENTYQ_SQLITE_PATH", format!("{root}/db/game.db")),
        ("TWENTYQ_IRIS_BOT_TOKEN", "local-test-only-bot-key".into()),
        ("TWENTYQ_IRIS_WEBHOOK_TOKEN", WEBHOOK.into()),
        ("GOOGLE_CLOUD_PROJECT", "unused".into()),
        ("TWENTYQ_API_KEY", "synthetic-public".into()),
        ("ADMIN_API_KEY", "synthetic-admin".into()),
        ("METRICS_ENABLED", "true".into()),
        ("TWENTYQ_METRICS_AUTH_TOKEN", "test-only-metrics".into()),
    ])
}

async fn peer(
    request: Request<iris_h3::RequestBody>,
    replies: mpsc::Sender<Value>,
) -> Response<Full<Bytes>> {
    let (status, body) = match request.uri().path() {
        "/ready" => (StatusCode::OK, json!({"status":"ready"})),
        "/auth/epoch" => (
            StatusCode::OK,
            json!({"epoch":"000102030405060708090a0b0c0d0e0f"}),
        ),
        "/reply" => {
            assert!(request.headers().contains_key(sdk::HEADER_IRIS_SIGNATURE));
            let bytes = request.into_body().collect().await.unwrap().to_bytes();
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            let ack = json!({"success":true,"delivery":"queued","requestId":"test-iris-receipt","room":value["room"],"type":value["type"]});
            replies.send(value).await.unwrap();
            (StatusCode::ACCEPTED, ack)
        }
        _ => panic!("unexpected peer request"),
    };
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap()
}

struct WebhookClient {
    client: iris_h3::Client,
    addr: SocketAddr,
}

fn message(id: &str, text: &str) -> Value {
    json!({"messageId":id,"room":"room","userId":"user","sender":"guest","text":text,"chatLogId":"100","type":"1"})
}

impl WebhookClient {
    async fn in_thread(&self, id: &str, text: &str, thread: &str) {
        assert_eq!(self.post(id, text, Some(thread)).await, StatusCode::OK);
    }

    async fn post(&self, id: &str, text: &str, thread: Option<&str>) -> StatusCode {
        let mut body = message(id, text);
        if let Some(root) = thread {
            body["threadId"] = root.into();
        }
        self.signed(id, body, WEBHOOK).await
    }

    async fn signed(&self, id: &str, json: Value, secret: &str) -> StatusCode {
        let Self { client, addr } = self;
        let mut request = Request::post(format!("https://{addr}/webhook/iris"))
            .header(header::HOST, addr.to_string())
            .header(header::CONTENT_TYPE, "application/json")
            .header(sdk::HEADER_IRIS_MESSAGE_ID, id)
            .body(Bytes::from(json.to_string()))
            .unwrap();
        webhooksign::sign_request(&mut request, secret).unwrap();
        let mut response = client.send(request.map(Full::new)).await.unwrap();
        while response.body.next().await.unwrap().is_some() {}
        response.head.status
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signed_h3_routes_decisions_hints_and_room_replies_to_their_own_threads() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let endpoint = tls::server(dir.path());
    let server = tls::server(dir.path());
    let probes = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http = probes.local_addr().unwrap();
    let health = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let health_addr = health.local_addr().unwrap();
    let monitor = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let metrics = monitor.local_addr().unwrap();
    let addr = server.local_addr().unwrap();
    let (store, service, listener) =
        local_service(dir.path(), endpoint.local_addr().unwrap()).await;
    let client = WebhookClient {
        client: tls::client(dir.path(), addr),
        addr,
    };
    let (tx, mut rx) = mpsc::channel(8);
    let stop_peer = CancellationToken::new();
    let iris = spawn_peer(endpoint, tx, stop_peer.clone());
    let stop = CancellationToken::new();
    let listeners = Listeners {
        server,
        probes,
        health: Some(health),
    };
    let work = spawn_service(service, listeners, monitor, stop.clone());
    timeout(Duration::from_secs(12), async {
        let local = verify_probes(http).await;
        verify_health_only(health_addr).await;
        check_webhook_exclusions(&client, &local, metrics, http).await;
        start_and_repeat(&client, &mut rx).await;
        check_hint_thread(&client, &listener, &mut rx).await;
        check_question(&client, listener, &mut rx).await;
        check_room_reply(&client, &mut rx).await;
        verify_diagnostics(&local, metrics, http).await;
    })
    .await
    .expect("the signed webhook flow must finish");
    client.client.close().await;
    stop.cancel();
    timeout(Duration::from_secs(5), work)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    stop_peer.cancel();
    assert_eq!(iris.await.unwrap(), iris_h3::Drained::Complete);
    assert!(rx.try_recv().is_err());
    Arc::try_unwrap(store).ok().unwrap().close().await.unwrap();
}

fn spawn_service(
    service: Arc<Service>,
    listeners: Listeners,
    monitor: TcpListener,
    stop: CancellationToken,
) -> tokio::task::JoinHandle<Result<(), Error>> {
    tokio::spawn(async move {
        service
            .supervise(listeners, Some(monitor), stop.cancelled())
            .await
    })
}

async fn verify_health_only(addr: SocketAddr) {
    let client = verify_probes(addr).await;
    for path in ["/admin/sessions", "/metrics", "/api/twentyq/riddles"] {
        let response = client
            .get(format!("http://{addr}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}

fn spawn_peer(
    endpoint: iris_h3::Server,
    tx: mpsc::Sender<Value>,
    end: CancellationToken,
) -> tokio::task::JoinHandle<iris_h3::Drained> {
    tokio::spawn(
        endpoint.serve(move |request| peer(request, tx.clone()), async move {
            end.cancelled().await;
            Instant::now() + Duration::from_secs(3)
        }),
    )
}

async fn local_service(path: &Path, addr: SocketAddr) -> (Arc<Store>, Arc<Service>, TcpListener) {
    service_with_settings(settings(path, addr)).await
}

async fn install_templates(database: &Path) -> Arc<templates_sqlite::Snapshot> {
    let path = database.with_file_name("templates.db");
    crate::message_templates::install(&path).await.unwrap();
    crate::message_templates::load(&path).await.unwrap()
}

#[tokio::test]
async fn a_missing_or_invalid_catalog_cannot_upgrade_a_game_database() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("state/game.db");
    let catalog = db.with_file_name("templates.db");
    store::tests::pre_template_store(&db).await;
    for invalid in [false, true] {
        if invalid {
            std::fs::write(&catalog, b"invalid catalog").unwrap();
        }
        assert!(matches!(Stores::open(&db).await, Err(Error::Templates(_))));
        let conn = sqlitedb::rusqlite::Connection::open(&db).unwrap();
        assert_eq!(
            conn.query_one("SELECT max(version) FROM sqlitedb_migrations", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
            10
        );
    }
}

async fn service_with_settings(env: Env) -> (Arc<Store>, Arc<Service>, TcpListener) {
    let config = Config::load(&env).unwrap();
    let store = Arc::new(Store::create(&config.database).await.unwrap());
    let (decisions, listener) = local_client().await;
    let vertex = Vertex::local_gemini(&env, &decisions, &listener);
    let templates = install_templates(&config.database).await;
    let service = Service::new(
        &env,
        config,
        Stores {
            game: Arc::clone(&store),
            templates,
        },
        Models { decisions, vertex },
    )
    .unwrap();

    (store, service, listener)
}

async fn verify_probes(http: SocketAddr) -> reqwest::Client {
    let local = reqwest::Client::builder().no_proxy().build().unwrap();
    for (route, expect) in [("/health", 200), ("/ready", 200), ("/webhook/iris", 404)] {
        let probe = local
            .get(format!("http://{http}{route}"))
            .send()
            .await
            .unwrap();
        assert_eq!(probe.status().as_u16(), expect);
    }
    local
}

async fn check_webhook_exclusions(
    webhook: &WebhookClient,
    local: &reqwest::Client,
    metrics: SocketAddr,
    http: SocketAddr,
) {
    let request = Request::get(format!("https://{}/webhook/iris", webhook.addr))
        .header(header::HOST, webhook.addr.to_string())
        .body(Full::new(Bytes::new()))
        .unwrap();
    let mut response = webhook.client.send(request).await.unwrap();
    assert_eq!(response.head.status, StatusCode::METHOD_NOT_ALLOWED);
    while response.body.next().await.unwrap().is_some() {}
    let post = local
        .post(format!("http://{http}/webhook/iris"))
        .send()
        .await
        .unwrap();
    assert_eq!(post.status(), StatusCode::NOT_FOUND);
    check_idle_webhook_metrics(local, metrics).await;
}

async fn check_idle_webhook_metrics(local: &reqwest::Client, metrics: SocketAddr) {
    let url = format!("http://{metrics}/metrics");
    let denied = local.get(&url).send().await.unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert!(denied.bytes().await.unwrap().is_empty());
    let data = local
        .get(url)
        .bearer_auth("test-only-metrics")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!data.contains("twentyq_webhook_last_accepted_timestamp_seconds"));
    assert!(webhook_timestamp(&data, "counter_start") > 0.0);
    for line in data
        .lines()
        .filter(|s| s.starts_with("twentyq_webhook_responses_total"))
    {
        assert!(line.ends_with(" 0"));
    }
}

async fn start_and_repeat(client: &WebhookClient, rx: &mut mpsc::Receiver<Value>) {
    let start = "/스자 시작 생물 동물";
    reject_unsigned(client, start).await;
    assert_eq!(client.post("start", start, None).await, StatusCode::OK);
    check_waiting(&rx.recv().await.unwrap());
    let reply = rx.recv().await.unwrap();
    check_start(&reply);
    assert_eq!(client.post("start", start, None).await, StatusCode::OK);
}

async fn reject_unsigned(client: &WebhookClient, start: &str) {
    assert_eq!(
        client
            .signed("start", message("start", start), "wrong")
            .await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .signed("private-header", message("different-id", start), WEBHOOK)
            .await,
        StatusCode::BAD_REQUEST
    );
    let mut invalid = message("private-scope", start);
    invalid["threadId"] = json!("invalid\tthread");
    assert_eq!(
        client.signed("private-scope", invalid, WEBHOOK).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

fn check_waiting(reply: &Value) {
    assert_eq!(reply["clientRequestId"], "twentyq:v1:start:waiting:0");
    assert_eq!(reply["threadId"], "100");
    assert!(reply["data"].as_str().unwrap().contains("잠시만"));
}

fn check_start(reply: &Value) {
    assert_eq!(reply["clientRequestId"], "twentyq:v1:start:reply:0");
    assert_eq!(reply["threadId"], "100");
    assert!(reply["data"].as_str().unwrap().contains("생물 → 동물"));
}

async fn check_hint_thread(
    client: &WebhookClient,
    listener: &TcpListener,
    rx: &mut mpsc::Receiver<Value>,
) {
    let thread = "891234567891234567";
    client.in_thread("other", "/스자 시작 음식", thread).await;
    check_wait_and_reply(rx, thread, "other", "음식").await;

    check_unjudged_hint(client, listener, rx, thread).await;
    client.in_thread("hint", "/스자 힌트", thread).await;
    serve_hint(
        listener,
        &decisions::tests::hint_batch(&[
            ("play", "no", 0.99),
            ("play", "yes", 0.99),
            ("play", "yes", 0.55),
            ("play", "no", 0.99),
        ]),
    )
    .await;
    check_wait_and_reply(
        rx,
        thread,
        "hint",
        &format!("💡#1 {HINT_SECOND} → 예 · {HINT_QUESTION} → 아니오"),
    )
    .await;
}

async fn check_unjudged_hint(
    client: &WebhookClient,
    listener: &TcpListener,
    rx: &mut mpsc::Receiver<Value>,
    thread: &str,
) {
    let unjudged = decisions::tests::hint_batch(&[("invalid", "other", 0.99); 4]);
    client.in_thread("hint-invalid", "/스자 힌트", thread).await;
    serve_hint(listener, &unjudged).await;
    check_wait_and_reply(rx, thread, "hint-invalid", "오류가 발생했습니다").await;
}

async fn check_wait_and_reply(
    rx: &mut mpsc::Receiver<Value>,
    thread: &str,
    id: &str,
    expected: &str,
) {
    let notice = receive_thread(rx, thread, id, "waiting").await;
    assert!(notice.contains("잠시만"));
    let answer = receive_thread(rx, thread, id, "reply").await;
    assert!(answer.contains(expected));
}

async fn receive_thread(
    rx: &mut mpsc::Receiver<Value>,
    thread: &str,
    id: &str,
    phase: &str,
) -> String {
    let reply = rx.recv().await.unwrap();
    assert_eq!(reply["threadId"], thread);
    assert_eq!(
        reply["clientRequestId"],
        format!("twentyq:v1:{id}:{phase}:0")
    );
    reply["data"].as_str().unwrap().to_owned()
}

const HINT_QUESTION: &str = "손바닥보다 큰가요?";
const HINT_SECOND: &str = "표면이 단단한 편인가요?";
const HINT_CANDIDATES: [&str; 4] = [
    HINT_QUESTION,
    HINT_SECOND,
    "테두리가 둥근 편인가요?",
    "두 손으로 들 만한가요?",
];

fn assert_hint_input(judged: &Value, count: usize) {
    if count == 1 {
        assert_eq!(judged["question"], HINT_QUESTION);
    } else {
        assert_eq!(judged["candidates"]["q1"], HINT_QUESTION);
        assert_eq!(judged["candidates"].as_object().unwrap().len(), count);
    }
    assert!(judged["target"].is_string());
}

async fn serve_hint(listener: &TcpListener, decision: &Value) {
    let count = serve_hint_question(listener).await;
    let (headers, request) =
        crate::test_http::serve_json(listener, 200, "application/json", &decision.to_string())
            .await;
    assert!(headers.starts_with("post /v1beta/decisions "));
    let judged: Value = serde_json::from_str(request["input"].as_str().unwrap()).unwrap();
    assert_hint_input(&judged, count);
}

async fn serve_hint_question(listener: &TcpListener) -> usize {
    serve_hint_candidates(listener, &HINT_CANDIDATES).await
}

async fn serve_hint_candidates(
    listener: &TcpListener,
    candidates: &[impl serde::Serialize + Sync],
) -> usize {
    let mut count = 0;
    let (headers, request) = crate::test_http::serve_json_with(
        listener,
        200,
        "text/event-stream",
        |request| {
            count = usize::try_from(
                request["generationConfig"]["responseJsonSchema"]["properties"]["questions"]
                    ["maxItems"]
                    .as_u64()
                    .unwrap(),
            )
            .unwrap();
            let output = json!({"questions": &candidates[..count]});
            let body = json!({"candidates":[{"content":{"parts":[{"text":output.to_string()}]},"finishReason":"STOP"}]});
            format!("data: {body}\n\n")
        },
    )
    .await;
    assert!(
        headers.starts_with("post /v1beta/models/gemini-helium:streamgeneratecontent?alt=sse ")
    );
    assert!(headers.contains("x-goog-api-key: test-only\r\n"));
    assert!(!headers.contains("authorization:"));
    let generation: Value =
        serde_json::from_str(request["contents"][0]["parts"][0]["text"].as_str().unwrap()).unwrap();
    let mut fields = generation.as_object().unwrap().keys().collect::<Vec<_>>();
    fields.sort_unstable();
    assert_eq!(
        fields,
        ["category", "history", "subcategory", "wrong_guesses"]
    );
    count
}

async fn check_room_reply(client: &WebhookClient, rx: &mut mpsc::Receiver<Value>) {
    assert_eq!(
        client.post("room", "/스자 모델", None).await,
        StatusCode::OK
    );
    let reply = rx.recv().await.unwrap();
    assert_eq!(reply["clientRequestId"], "twentyq:v1:room:reply:0");
    assert!(reply["threadId"].is_null());
    let text = reply["data"].as_str().unwrap();
    assert!(text.contains("Gemini API") && text.contains("gemini-helium"));
}

async fn check_question(
    client: &WebhookClient,
    listener: TcpListener,
    rx: &mut mpsc::Receiver<Value>,
) {
    client
        .in_thread("question", "/스자 숲에 사나요", "100")
        .await;
    let request = decide(listener, 200, &property("yes", 0.99).to_string()).await;
    assert_eq!(request["model"], decisions::MODEL);
    let text = receive_thread(rx, "100", "question", "reply").await;
    assert_eq!(text, "[생물 → 동물] 힌트 1회 남음\n\n▶ Q1 숲에 사나요 → 예");
}

async fn verify_diagnostics(client: &reqwest::Client, metrics: SocketAddr, http: SocketAddr) {
    let endpoint = format!("http://{metrics}/diagnostics/workers");
    assert_eq!(
        client.get(&endpoint).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    check_workers(client, &endpoint).await;
    assert_eq!(
        client
            .get(format!("http://{http}/metrics"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let data = client
        .get(format!("http://{metrics}/metrics"))
        .bearer_auth("test-only-metrics")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    check_metrics(&data);
}

async fn check_workers(client: &reqwest::Client, endpoint: &str) {
    let result = client
        .get(endpoint)
        .bearer_auth("test-only-metrics")
        .send()
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::OK);
    let envelope: Value = jsonv::from_bytes(&result.bytes().await.unwrap()).unwrap();
    assert_eq!(envelope["profile"]["id"], "twentyq-test");
    assert_eq!(envelope["complete"], true);
    assert!(envelope.to_string().contains("sqlite"));
}

fn webhook_timestamp(data: &str, field: &str) -> f64 {
    let prefix = format!("twentyq_webhook_{field}_timestamp_seconds ");
    data.lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .expect("webhook timestamp")
        .parse()
        .expect("epoch seconds")
}

fn check_metrics(data: &str) {
    assert!(webhook_timestamp(data, "counter_start") <= webhook_timestamp(data, "last_accepted"));
    for expected in [
        "twentyq_webhook_responses_total{status=\"200\"} 7\n",
        "twentyq_webhook_responses_total{status=\"400\"} 1\n",
        "twentyq_webhook_responses_total{status=\"401\"} 1\n",
        "twentyq_webhook_responses_total{status=\"503\"} 1\n",
        "twentyq_webhook_responses_total{status=\"other\"} 0\n",
        "twentyq_webhook_last_accepted_timestamp_seconds ",
        "twentyq_decisions_requests_total 3\n",
        "twentyq_gemini_requests_total 2\n",
        "twentyq_decisions_input_tokens_total 243\n",
        "twentyq_decisions_observed_usage_total 3\n",
        "twentyq_hint_requests_total 2\n",
        "twentyq_hint_review_requests_total 0\n",
        "twentyq_hint_duration_ms_total ",
        "twentyq_hint_generation_requests_total 2\n",
        "twentyq_hint_decisions_requests_total 2\n",
        "twentyq_hint_outcomes_total{stage=\"unnarrowed\",composition=\"declined\"} 1\n",
        "twentyq_hint_outcomes_total{stage=\"unnarrowed\",composition=\"positive_negative\"} 1\n",
        "twentyq_webhook_inbox_rows",
        "iris_stack_worker_",
        "twentyq_decisions_results_total{outcome=\"judged\"} 2",
    ] {
        assert!(data.contains(expected), "{expected}");
    }
    for private in [
        "guest",
        "숲에 사나요",
        HINT_QUESTION,
        "test-only-metrics",
        "local-test-only-hmac-key",
        "synthetic-admin",
        "twentyq:v1:start:reply:0",
        "private-header",
        "different-id",
        "private-scope",
        "891234567891234567",
    ] {
        assert!(!data.contains(private));
    }
}

#[tokio::test]
async fn accept_failures_leave_a_side_listener_running_until_shutdown() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let (_store, service, _) = local_service(dir.path(), "127.0.0.1:1".parse().unwrap()).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let listener = listener.into_std().unwrap();
    let socket = std::os::fd::OwnedFd::from(listener.try_clone().unwrap());
    std::net::TcpStream::from(socket)
        .shutdown(std::net::Shutdown::Both)
        .unwrap();
    assert!(
        listener
            .accept()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::InvalidInput)
    );
    let listener = TcpListener::from_std(listener).unwrap();
    let mut serving = tokio::spawn(Arc::clone(&service).listen(listener, ingress::Plane::Health));
    if let Ok(stopped) = timeout(Duration::from_millis(50), &mut serving).await {
        panic!("accept failure ended the listener: {:?}", stopped.unwrap());
    }
    service.stop.cancel();
    timeout(Duration::from_secs(3), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_panicked_connection_leaves_the_listener_answering_requests() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let (_store, service, _) = local_service(dir.path(), "127.0.0.1:1".parse().unwrap()).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut connections = JoinSet::new();
    let failed = connections.spawn(async { panic!("synthetic connection panic") });
    while !failed.is_finished() {
        tokio::task::yield_now().await;
    }
    let serving = tokio::spawn(Arc::clone(&service).accept_connections(
        listener,
        ingress::Plane::Health,
        connections,
    ));
    timeout(Duration::from_secs(3), verify_probes(addr))
        .await
        .unwrap();
    service.stop.cancel();
    timeout(Duration::from_secs(3), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_panicked_connection_does_not_abort_the_remaining_drain() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let (_store, service, _) = local_service(dir.path(), "127.0.0.1:1".parse().unwrap()).await;
    let mut connections = JoinSet::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    connections.spawn(async { panic!("synthetic connection panic") });
    connections.spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        tx.send(()).unwrap();
    });
    service.drain_connections(connections).await;
    rx.await.unwrap();
}

#[tokio::test]
async fn an_unready_iris_does_not_lease_the_pending_reply_and_recovers_without_new_ingress() {
    verify_iris_recovery(Recovery::Accepted).await;
}

#[tokio::test]
async fn shutdown_during_iris_probe_does_not_lease_the_reply() {
    verify_iris_recovery(Recovery::Shutdown).await;
}

#[tokio::test]
async fn a_room_failure_stops_replay_but_an_unknown_reason_preserves_the_original_request() {
    for (reason, status) in [
        ("room_not_joined", "dead"),
        ("future_failure", "outcome_unknown"),
    ] {
        verify_iris_recovery(Recovery::Conflict { reason, status }).await;
    }
}

#[derive(Clone, Copy)]
enum Recovery {
    Shutdown,
    Accepted,
    Conflict {
        reason: &'static str,
        status: &'static str,
    },
}

async fn recovery_peer(
    request: Request<iris_h3::RequestBody>,
    tx: mpsc::Sender<Value>,
    probe: mpsc::Sender<tokio::sync::oneshot::Sender<StatusCode>>,
    recovery: Recovery,
) -> Response<Full<Bytes>> {
    if request.uri().path() == "/ready" {
        let (release, wait) = tokio::sync::oneshot::channel();
        probe.send(release).await.unwrap();
        return ingress::response(wait.await.unwrap_or(StatusCode::SERVICE_UNAVAILABLE), "");
    }
    let reply = request.uri().path() == "/reply";
    let response = peer(request, tx).await;
    if reply && let Recovery::Conflict { reason, .. } = recovery {
        let body =
            json!({"code":"CLIENT_REQUEST_ID_FAILED","reason":reason,"requestId":"lost-receipt"});
        return Response::builder()
            .status(StatusCode::CONFLICT)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(body.to_string())))
            .unwrap();
    }
    response
}

async fn check_recovered_reply(
    db: sqlitedb::rusqlite::Connection,
    reply: &Value,
    recovery: Recovery,
) {
    assert_eq!(reply["room"], "paused");
    let id = reply["clientRequestId"].as_str().unwrap();
    let (status, receipt) = match recovery {
        Recovery::Shutdown => unreachable!(),
        Recovery::Accepted => ("accepted", Some("test-iris-receipt")),
        Recovery::Conflict { status, .. } => (status, None),
    };
    while !db
        .query_row(
            "SELECT claim_token IS NULL FROM iris_reply_outbox WHERE client_request_id=?1",
            [id],
            |row| row.get::<_, bool>(0),
        )
        .unwrap()
    {
        tokio::task::yield_now().await;
    }
    assert!(
        db.query_one(
            "SELECT status=?2 AND attempts=1 AND lease_until IS NULL AND iris_request_id IS ?3
         AND (payload IS NOT NULL)=(?2='outcome_unknown') AND NOT EXISTS
         (SELECT 1 FROM iris_reply_outbox WHERE phase='fallback')
         FROM iris_reply_outbox WHERE client_request_id=?1",
            (id, status, receipt),
            |row| row.get::<_, bool>(0),
        )
        .unwrap()
    );
}

async fn verify_iris_recovery(recovery: Recovery) {
    use sqlitedb::rusqlite::Connection;
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let endpoint = tls::server(dir.path());
    let (store, service, _listener) =
        local_service(dir.path(), endpoint.local_addr().unwrap()).await;
    let (tx, mut rx) = mpsc::channel(2);
    let (probe, mut seen) = mpsc::channel(2);
    let stop = service.stop.clone();
    let peer_task = tokio::spawn(endpoint.serve(
        move |request| recovery_peer(request, tx.clone(), probe.clone(), recovery),
        async move {
            stop.cancelled().await;
            Instant::now() + Duration::from_secs(3)
        },
    ));
    assert!(!service.publisher.has_due().await.unwrap());
    store::tests::ask_in_room(&store, "paused", "/스자 현황").await;
    let worker = tokio::spawn(Arc::clone(&service).inbox_worker());
    let replies = tokio::spawn(Arc::clone(&service).reply_worker());
    timeout(Duration::from_secs(12), async {
        let db = Connection::open(dir.path().join("db/game.db")).unwrap();
        let first = seen.recv().await.unwrap();
        if matches!(recovery, Recovery::Shutdown) {
            service.stop.cancel();
            timeout(Duration::from_secs(1), replies)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            drop(first);
            assert!(awaiting_first_attempt(&db));
            return;
        }
        store.test_execute(
            "INSERT INTO iris_reply_outbox(scope,message_id,phase,ordinal,room_id,client_request_id,
                payload,payload_hash,available_at,created_at,updated_at,expires_at)
             SELECT scope,'expired','reply',0,room_id,'twentyq:v1:expired:reply:0',
                payload,payload_hash,available_at,created_at,updated_at,created_at
             FROM iris_reply_outbox WHERE room_id='paused' LIMIT 1",
        ).await;
        first.send(StatusCode::SERVICE_UNAVAILABLE).unwrap();
        seen.recv()
            .await
            .unwrap()
            .send(StatusCode::NO_CONTENT)
            .unwrap();
        let resume = seen.recv().await.unwrap();
        assert!(rx.try_recv().is_err());
        assert!(awaiting_first_attempt(&db));
        assert_eq!(
            store.activity.iris_probe_failures.load(Ordering::Relaxed),
            2
        );
        assert!(
            db.query_one(
                "SELECT status='dead' AND attempts=0 AND first_attempt_at IS NULL
              AND claim_token IS NULL AND lease_until IS NULL AND payload IS NULL
             FROM iris_reply_outbox WHERE message_id='expired'",
                [],
                |row| row.get::<_, bool>(0),
            )
            .unwrap()
        );
        resume.send(StatusCode::OK).unwrap();
        let reply = rx.recv().await.unwrap();
        check_recovered_reply(db, &reply, recovery).await;
        service.stop.cancel();
        replies.await.unwrap().unwrap();
    })
    .await
    .expect("recovery without new work");
    worker.await.unwrap().unwrap();
    peer_task.await.unwrap();
    assert!(rx.try_recv().is_err());
    service.iris.close().await;
    drop(service);
    Arc::try_unwrap(store).ok().unwrap().close().await.unwrap();
}

fn awaiting_first_attempt(db: &sqlitedb::rusqlite::Connection) -> bool {
    db.query_row(
        "SELECT attempts=0 AND status='pending' AND first_attempt_at IS NULL AND lease_until IS NULL
         AND claim_token IS NULL AND payload IS NOT NULL FROM iris_reply_outbox WHERE room_id='paused'",
        [],
        |row| row.get(0),
    ).unwrap()
}

#[tokio::test]
async fn waiting_for_one_room_does_not_block_a_newly_due_room() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let (store, service, listener) =
        local_service(dir.path(), "127.0.0.1:1".parse().unwrap()).await;
    store::tests::ask_in_room(&store, "first", "/스자 생물인가요?").await;
    let worker = tokio::spawn(Arc::clone(&service).inbox_worker());
    let (mut stream, _) = timeout(Duration::from_secs(3), listener.accept())
        .await
        .unwrap()
        .unwrap();
    store::tests::ask_in_room(&store, "second", "/스자 현황").await;
    service.inbox.notify_one();
    timeout(
        Duration::from_secs(3),
        store.activity.reply_ready.notified(),
    )
    .await
    .expect("second room must finish before the model responds");
    assert!(
        store
            .claim_inbox(Duration::from_secs(30))
            .await
            .unwrap()
            .is_none()
    );
    service.stop.cancel();
    tokio::io::AsyncWriteExt::shutdown(&mut stream)
        .await
        .unwrap();
    timeout(Duration::from_secs(3), worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn statistics_backlog_does_not_reschedule_an_idle_runtime_cleanup() {
    use tokio::time::{Instant, advance, pause};

    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let (_, service, _) = local_service(dir.path(), "127.0.0.1:1".parse().unwrap()).await;
    pause();
    let runtime = service
        .next_cleanup(Ok(store::Cleanup::default()), service.workers.cleanup)
        .unwrap();
    let day = Duration::from_hours(24);
    let pending = store::Cleanup {
        deleted: 1,
        backlogged: 1,
    };
    let stats = service.next_cleanup(Ok(pending), day).unwrap();
    assert_eq!(stats, Instant::now() + service.workers.active);
    advance(service.workers.active).await;
    assert!(stats <= Instant::now() && Instant::now() < runtime);
    let next = service
        .next_cleanup(Ok(store::Cleanup::default()), day)
        .unwrap();
    assert_eq!(next, Instant::now() + day);
    assert!(runtime < next);
    assert!(
        service
            .next_cleanup(Err(store::Error::InvalidData), day)
            .is_err()
    );
}

#[tokio::test]
async fn cleanup_worker_drains_statistics_without_repeating_runtime_cleanup() {
    use sqlitedb::rusqlite::Connection;
    use tokio::time::{advance, pause};

    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let (_, mut service, _) = local_service(dir.path(), "127.0.0.1:1".parse().unwrap()).await;
    let db = Connection::open(dir.path().join("db/game.db")).unwrap();
    db.execute_batch(
        "WITH RECURSIVE series(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM series WHERE n<20001)
         INSERT INTO game_sessions(session_id,chat_id,category,target,result,participant_count,question_count,hint_count,completed_at,created_at)
         SELECT 'game'||n,'r','FOOD','사과','CORRECT',2,1,0,1,1 FROM series;",
    )
    .unwrap();
    let count = |sql: &str| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    let sessions = "SELECT count(*) FROM game_sessions";
    let nonces = "SELECT count(*) FROM iris_nonce";
    let workers = &mut Arc::get_mut(&mut service).unwrap().workers;
    workers.cleanup = Duration::from_hours(1);
    workers.active = Duration::from_millis(1);
    pause();
    let worker = tokio::spawn(Arc::clone(&service).cleanup_worker());
    let started = std::time::Instant::now();
    while count(sessions) != 1 {
        assert!(started.elapsed() < Duration::from_secs(30));
        tokio::task::yield_now().await;
    }
    db.execute(
        "INSERT INTO iris_nonce(scope,nonce_key,expires_at,created_at) VALUES ('twentyq','next',1,1)",
        [],
    )
    .unwrap();
    while count(sessions) != 0 {
        assert!(started.elapsed() < Duration::from_secs(30));
        advance(service.workers.active).await;
    }
    assert_eq!(count(nonces), 1);
    advance(service.workers.cleanup).await;
    while count(nonces) != 0 {
        assert!(started.elapsed() < Duration::from_secs(30));
        tokio::task::yield_now().await;
    }
    service.stop.cancel();
    worker.await.unwrap().unwrap();
}

#[tokio::test]
async fn only_definite_write_contention_yields_the_worker_without_stopping_the_service() {
    use sqlitedb::rusqlite::{self, ffi};
    use std::sync::atomic::Ordering;

    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let (store, service, _) = local_service(dir.path(), "127.0.0.1:1".parse().unwrap()).await;
    let busy = || rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_BUSY), None);
    let respond = |error| service.completed(Err(bot::Error::State(error)));
    for error in [
        store::Error::Expired,
        store::Error::Database(sqlitedb::Error::Deadline),
        store::Error::Database(sqlitedb::Error::Sqlite {
            action: "begin transaction",
            source: busy(),
        }),
        store::Error::Sql(busy()),
    ] {
        assert!(!respond(error).unwrap());
    }
    for fenced in [
        store::Error::Fenced,
        store::Error::Stale,
        store::Error::Shared(Arc::new(store::Error::Fenced)),
        store::Error::Shared(Arc::new(store::Error::Stale)),
    ] {
        assert!(!respond(fenced).unwrap());
    }
    assert!(respond(store::Error::CommitUnknown(busy())).is_err());
    assert!(respond(store::Error::Database(sqlitedb::Error::Closed)).is_err());
    assert_eq!(store.activity.contention.load(Ordering::Relaxed), 4);
}

#[tokio::test]
async fn fatal_worker_error_stops_claims_and_drains_unrelated_jobs_before_returning() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let endpoint = tls::server(dir.path());
    let (_store, service, _listener) =
        local_service(dir.path(), endpoint.local_addr().unwrap()).await;
    let mut pool = JoinSet::new();
    let stop = service.stop.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    pool.spawn(async move {
        stop.cancelled().await;
        tx.send(()).unwrap();
        Ok(bot::Progress::Completed)
    });
    pool.spawn(async { Err(bot::Error::Settings) });
    let result = timeout(
        Duration::from_secs(3),
        service.drain_games(pool, Err(Error::State(store::Error::InvalidData))),
    )
    .await
    .unwrap();
    assert_matches!(result, Err(Error::State(store::Error::InvalidData)));
    rx.await.unwrap();
    assert!(service.stop.is_cancelled());
    timeout(
        Duration::from_secs(1),
        service.store.activity.reply_ready.notified(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn non_loopback_metrics_requires_opt_in_and_strong_token() {
    let (_dir, store) = store::tests::imported().await;
    let workers =
        Workers::from_env(&Env::from_pairs([("STACK_WORKER_PROFILE_FILE", PROFILE)])).unwrap();
    let strong = "synthetic-metrics-token-with-at-least-32-bytes";
    for invalid in [
        Env::from_pairs([
            ("METRICS_ENABLED", "true"),
            ("TWENTYQ_METRICS_ADDR", "0.0.0.0:40259"),
            ("TWENTYQ_METRICS_AUTH_TOKEN", strong),
        ]),
        Env::from_pairs([
            ("METRICS_ENABLED", "true"),
            ("TWENTYQ_METRICS_ADDR", "0.0.0.0:40259"),
            ("TWENTYQ_METRICS_ALLOW_NON_LOOPBACK", "true"),
            ("TWENTYQ_METRICS_AUTH_TOKEN", "too-short"),
        ]),
        Env::from_pairs([
            ("METRICS_ENABLED", "true"),
            ("TWENTYQ_METRICS_ADDR", "0.0.0.0:40259"),
            ("TWENTYQ_METRICS_ALLOW_NON_LOOPBACK", "true"),
            (
                "TWENTYQ_METRICS_AUTH_TOKEN",
                "synthetic metrics token with spaces and 32 bytes",
            ),
        ]),
        Env::from_pairs([
            ("METRICS_ENABLED", "true"),
            ("TWENTYQ_METRICS_ADDR", "127.0.0.1:40259"),
            ("TWENTYQ_METRICS_ALLOW_NON_LOOPBACK", "true"),
            ("TWENTYQ_METRICS_AUTH_TOKEN", "too-short"),
        ]),
    ] {
        assert!(monitor::Monitor::new(&invalid, &workers, &store).is_err());
    }
    let valid = Env::from_pairs([
        ("METRICS_ENABLED", "true"),
        ("TWENTYQ_METRICS_ADDR", "0.0.0.0:40259"),
        ("TWENTYQ_METRICS_ALLOW_NON_LOOPBACK", "true"),
        ("TWENTYQ_METRICS_AUTH_TOKEN", strong),
    ]);
    assert!(monitor::Monitor::new(&valid, &workers, &store).is_ok());
}
