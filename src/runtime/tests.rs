use bytes::Bytes;
use http::{Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use iris_client::{self as sdk, webhooksign};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::Path;
use tokio::sync::mpsc;

use super::*;
use crate::decisions::tests::{local_client, property, serve as decide};

mod api;
mod tls;

const PROFILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/worker-profile.json"
);
const WEBHOOK: &str = "local-test-only-hmac-key";

fn settings(dir: &Path, peer: SocketAddr) -> Env {
    let root = dir.to_str().unwrap();
    Env::from_pairs([
        ("STACK_WORKER_PROFILE_FILE", PROFILE.to_owned()),
        ("TWENTYQ_COMMAND_PREFIX", "/스자".into()),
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
    let body = match request.uri().path() {
        "/auth/epoch" => json!({"epoch":"000102030405060708090a0b0c0d0e0f"}),
        "/reply" => {
            assert!(request.headers().contains_key(sdk::HEADER_IRIS_SIGNATURE));
            let bytes = request.into_body().collect().await.unwrap().to_bytes();
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            let ack = json!({"success":true,"delivery":"queued","requestId":"test-iris-receipt","room":value["room"],"type":value["type"]});
            replies.send(value).await.unwrap();
            ack
        }
        _ => panic!("unexpected peer request"),
    };
    Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap()
}

struct WebhookClient {
    client: iris_h3::Client,
    addr: SocketAddr,
}

impl WebhookClient {
    async fn post(&self, id: &str, text: &str, secret: &str) -> StatusCode {
        let Self { client, addr } = self;
        let json = json!({"messageId":id,"room":"room","userId":"user","sender":"guest","text":text,"chatLogId":"100","threadId":"100","type":"1"});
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
async fn signed_h3_to_google_mock_and_iris_h3_uses_one_receipt_per_message() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let endpoint = tls::server(dir.path());
    let server = tls::server(dir.path());
    let probes = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http = probes.local_addr().unwrap();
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
    let shutdown = stop.clone();
    let work = tokio::spawn(async move {
        service
            .supervise(
                Listeners { server, probes },
                Some(monitor),
                shutdown.cancelled(),
            )
            .await
    });
    timeout(Duration::from_secs(12), async {
        let local = verify_probes(http).await;
        start_and_repeat(&client, &mut rx).await;
        check_question(&client, listener, &mut rx).await;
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
    let env = settings(path, addr);
    let config = Config::load(&env).unwrap();
    let store = Arc::new(Store::create(&config.database).await.unwrap());
    let (decisions, listener) = local_client().await;
    let vertex = Vertex::new(
        &env,
        google_cloud_auth::credentials::anonymous::Builder::new().build(),
    )
    .unwrap();
    let service = Service::new(
        &env,
        config,
        Arc::clone(&store),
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

async fn start_and_repeat(client: &WebhookClient, rx: &mut mpsc::Receiver<Value>) {
    let start = "/스자 시작 생물";
    reject_unsigned(client, start).await;
    assert_eq!(client.post("start", start, WEBHOOK).await, StatusCode::OK);
    check_waiting(&rx.recv().await.unwrap());
    let reply = rx.recv().await.unwrap();
    check_start(&reply);
    assert_eq!(client.post("start", start, WEBHOOK).await, StatusCode::OK);
}

async fn reject_unsigned(client: &WebhookClient, start: &str) {
    assert!(!client.post("start", start, "wrong").await.is_success());
}

fn check_waiting(reply: &Value) {
    assert_eq!(reply["clientRequestId"], "twentyq:v1:start:waiting:0");
    assert_eq!(reply["threadId"], "100");
    assert!(reply["data"].as_str().unwrap().contains("잠시만"));
}

fn check_start(reply: &Value) {
    assert_eq!(reply["clientRequestId"], "twentyq:v1:start:reply:0");
    assert_eq!(reply["threadId"], "100");
    assert!(reply["data"].as_str().unwrap().contains("생물"));
}

async fn check_question(
    client: &WebhookClient,
    listener: TcpListener,
    rx: &mut mpsc::Receiver<Value>,
) {
    assert_eq!(
        client.post("question", "/스자 숲에 사나요", WEBHOOK).await,
        StatusCode::OK
    );
    let request = decide(listener, 200, &property("yes", 0.99).to_string()).await;
    assert_eq!(request["model"], decisions::MODEL);
    let answer = rx.recv().await.unwrap();
    assert_eq!(answer["clientRequestId"], "twentyq:v1:question:reply:0");
    assert!(answer["data"].as_str().unwrap().contains("숲에 사나요"));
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

fn check_metrics(data: &str) {
    for expected in [
        "twentyq_decisions_requests_total 1\n",
        "twentyq_decisions_input_tokens_total 81\n",
        "twentyq_decisions_observed_usage_total 1\n",
        "twentyq_pending_queue_rows",
        "iris_stack_worker_",
        "twentyq_decisions_results_total{outcome=\"judged\"} 1",
    ] {
        assert!(data.contains(expected), "{expected}");
    }
    for private in [
        "guest",
        "숲에 사나요",
        "test-only-metrics",
        "local-test-only-hmac-key",
        "synthetic-admin",
        "twentyq:v1:start:reply:0",
    ] {
        assert!(!data.contains(private));
    }
}

#[tokio::test]
async fn waiting_for_one_room_does_not_block_a_newly_due_room() {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let (store, service, listener) =
        local_service(dir.path(), "127.0.0.1:1".parse().unwrap()).await;
    store::tests::queue_question(&store, "first", "/스자 생물인가요?").await;
    let worker = tokio::spawn(Arc::clone(&service).pending_worker());
    let (mut stream, _) = timeout(Duration::from_secs(3), listener.accept())
        .await
        .unwrap()
        .unwrap();
    store::tests::queue_question(&store, "second", "/스자 현황").await;
    service.pending.notify_one();
    timeout(
        Duration::from_secs(3),
        store.activity.reply_ready.notified(),
    )
    .await
    .expect("second room must finish before the model responds");
    assert_eq!(
        store.due_scopes("", 32).await.unwrap(),
        Vec::<String>::new()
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
