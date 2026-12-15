use super::*;
use iris_h3::Drained;
use tokio::runtime::{Builder, Runtime};

#[test]
fn h3_shutdown_distinguishes_active_handlers_from_transport_acknowledgements() {
    let mut diagnostic = Vec::new();
    finish_h3(Drained::Complete, &mut diagnostic).unwrap();
    assert_eq!(diagnostic, b"");
    for (requests, deliveries) in [(0, 0), (0, 2), (1, 0), (3, 2)] {
        diagnostic.clear();
        let result = finish_h3(
            Drained::Forced {
                requests,
                deliveries,
            },
            &mut diagnostic,
        );
        if requests == 0 {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(Error::Drain)));
        }
        assert_eq!(
            String::from_utf8_lossy(&diagnostic),
            format!(
                "HTTP/3 shutdown forced active_requests={requests} pending_acks={deliveries}\n"
            )
        );
    }
}

fn pause_after_request(dir: &Path, addr: SocketAddr, entered: &Notify) -> Runtime {
    let peer = Builder::new_current_thread().enable_all().build().unwrap();
    peer.block_on(async {
        let client = tls::client(dir, addr);
        let request = Request::get(format!("https://{addr}/health"))
            .header(header::HOST, addr.to_string())
            .body(Full::new(Bytes::new()))
            .unwrap();
        let sending = tokio::spawn(async move { client.send(request).await });
        timeout(Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        assert!(!sending.is_finished());
    });
    peer
}

fn shutdown_with_paused_peer(complete_request: bool) -> Drained {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let server_runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let server = server_runtime.block_on(async { tls::server(dir.path()) });
    let addr = server.local_addr().unwrap();
    let entered = Arc::new(Notify::new());
    let stop = CancellationToken::new();
    let started = Arc::clone(&entered);
    let release = stop.clone();
    let shutdown = stop.clone();
    let serving = server_runtime.spawn(server.serve(
        move |_| {
            let started = Arc::clone(&started);
            let release = release.clone();
            async move {
                started.notify_one();
                if complete_request {
                    release.cancelled().await;
                } else {
                    std::future::pending::<()>().await;
                }
                Response::new(Full::new(Bytes::from_static(b"ok")))
            }
        },
        async move {
            shutdown.cancelled().await;
            Instant::now() + Duration::from_millis(300)
        },
    ));
    let peer = pause_after_request(dir.path(), addr, &entered);
    stop.cancel();
    let result = server_runtime.block_on(async {
        timeout(Duration::from_secs(5), serving)
            .await
            .unwrap()
            .unwrap()
    });
    drop(peer);
    result
}

#[test]
fn an_unacknowledged_response_does_not_fail_shutdown() {
    let done = shutdown_with_paused_peer(true);
    assert_eq!(
        done,
        Drained::Forced {
            requests: 0,
            deliveries: 1
        }
    );
    finish_h3(done, std::io::sink()).unwrap();
}

#[test]
fn a_handler_still_running_at_the_deadline_fails_shutdown() {
    let done = shutdown_with_paused_peer(false);
    assert!(matches!(done, Drained::Forced { requests: 1, .. }));
    assert!(matches!(
        finish_h3(done, std::io::sink()),
        Err(Error::Drain)
    ));
}
