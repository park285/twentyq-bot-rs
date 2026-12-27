use std::convert::Infallible;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::Full;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinError, JoinSet};
use tokio::time::timeout;

use super::{Error, Service};

const ACCEPT_RETRY_MIN: Duration = Duration::from_millis(5);
const ACCEPT_RETRY_MAX: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
pub(super) enum Plane {
    Main,
    Metrics,
    Health,
}

pub(super) type Reply = Response<Full<Bytes>>;

pub(super) fn response(status: StatusCode, text: &'static str) -> Reply {
    let mut reply = Response::new(Full::new(Bytes::from_static(text.as_bytes())));
    *reply.status_mut() = status;
    if !text.is_empty() {
        reply.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        );
    }
    reply
}

fn report_connection(finished: Result<(), JoinError>) {
    if let Err(error) = finished {
        let _ = writeln!(std::io::stderr(), "HTTP/1 connection failed: {error}");
    }
}

async fn available(
    stop: &tokio_util::sync::CancellationToken,
    read: impl Future<Output = Result<crate::store::Origin, crate::store::Error>>,
) -> bool {
    matches!(
        stop.run_until_cancelled(timeout(Duration::from_secs(2), read))
            .await,
        Some(Ok(Ok(_)))
    ) && !stop.is_cancelled()
}

impl Service {
    pub(super) async fn request(
        self: Arc<Self>,
        mut request: Request<iris_h3::RequestBody>,
    ) -> Reply {
        *request.version_mut() = http::Version::HTTP_3;
        match request.uri().path() {
            "/webhook/iris" if request.method() == Method::POST => {
                let status = self.webhook.handle(request).await;
                self.store.activity.webhook_response(status);
                if status == StatusCode::OK {
                    self.inbox.notify_one();
                }
                response(status, "")
            }
            "/webhook/iris" => response(StatusCode::METHOD_NOT_ALLOWED, ""),
            "/health" | "/ready" => self.probe(&request).await,
            _ => {
                let Some(remote) = request.extensions().get::<iris_h3::RemoteAddr>().copied()
                else {
                    return response(StatusCode::BAD_REQUEST, "");
                };
                self.api(request, remote.0.ip()).await
            }
        }
    }

    pub(super) async fn ready(&self) -> Reply {
        if available(&self.stop, self.store.origin()).await {
            response(StatusCode::OK, r#"{"status":"ready"}"#)
        } else {
            response(
                StatusCode::SERVICE_UNAVAILABLE,
                r#"{"status":"unavailable"}"#,
            )
        }
    }

    async fn probe<B: Sync>(&self, request: &Request<B>) -> Reply {
        match request.uri().path() {
            "/health" | "/ready" if request.method() != Method::GET => {
                response(StatusCode::METHOD_NOT_ALLOWED, "")
            }
            "/health" => response(StatusCode::OK, r#"{"status":"ok"}"#),
            "/ready" => self.ready().await,
            _ => response(StatusCode::NOT_FOUND, ""),
        }
    }

    pub(super) async fn listen(
        self: Arc<Self>,
        listener: TcpListener,
        plane: Plane,
    ) -> Result<(), Error> {
        self.accept_connections(listener, plane, JoinSet::new())
            .await
    }

    pub(super) async fn accept_connections(
        self: Arc<Self>,
        listener: TcpListener,
        plane: Plane,
        mut serving: JoinSet<()>,
    ) -> Result<(), Error> {
        let mut retry = ACCEPT_RETRY_MIN;
        loop {
            tokio::select! {
                biased;
                ()=self.stop.cancelled()=>break,
                Some(finished)=serving.join_next(),if !serving.is_empty()=>report_connection(finished),
                incoming = listener.accept(), if serving.len() < 64 => {
                    let Some((stream,remote))=self.accepted(incoming,&mut retry).await else {continue};
                    serving.spawn(Arc::clone(&self).http_connection(stream,remote.ip(),plane));
                }
            }
        }
        self.drain_connections(serving).await;
        Ok(())
    }

    async fn accepted(
        &self,
        incoming: std::io::Result<(TcpStream, SocketAddr)>,
        retry: &mut Duration,
    ) -> Option<(TcpStream, SocketAddr)> {
        match incoming {
            Ok(connection) => {
                *retry = ACCEPT_RETRY_MIN;
                Some(connection)
            }
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "HTTP/1 accept failed: {error}");
                self.stop
                    .run_until_cancelled(tokio::time::sleep(*retry))
                    .await;
                *retry = retry.saturating_mul(2).min(ACCEPT_RETRY_MAX);
                None
            }
        }
    }

    pub(super) async fn drain_connections(&self, mut serving: JoinSet<()>) {
        let drain = async {
            while let Some(done) = serving.join_next().await {
                report_connection(done);
            }
        };
        if timeout(self.workers.grace, drain).await.is_err() {
            serving.shutdown().await;
        }
    }
    async fn http_connection(
        self: Arc<Self>,
        stream: TcpStream,
        remote: std::net::IpAddr,
        plane: Plane,
    ) {
        let handler = service_fn(move |request: Request<hyper::body::Incoming>| {
            let state = Arc::clone(&self);
            async move {
                let reply = match plane {
                    Plane::Main => match request.uri().path() {
                        "/health" | "/ready" => state.probe(&request).await,
                        "/webhook/iris" => response(StatusCode::NOT_FOUND, ""),
                        _ => state.api(request, remote).await,
                    },
                    Plane::Metrics => state.diagnostics(&request),
                    Plane::Health => state.probe(&request).await,
                };
                Ok::<_, Infallible>(reply)
            }
        });
        let connection = http1::Builder::new()
            .keep_alive(false)
            .max_buf_size(16 * 1024)
            .serve_connection(TokioIo::new(stream), handler);
        let _ = timeout(Duration::from_secs(15), connection).await;
    }
}

#[cfg(test)]
mod tests {
    use super::available;
    use crate::store::{Error, Origin};
    use tokio_util::sync::CancellationToken;

    #[tokio::test(start_paused = true)]
    async fn readiness_is_revoked_even_if_the_last_database_read_succeeds() {
        let stop = CancellationToken::new();
        assert!(available(&stop, async { Ok(Origin::Fresh) }).await);
        assert!(!available(&stop, async { Err(Error::MissingOrigin) }).await);
        assert!(!available(&stop, std::future::pending()).await);
        let shutdown = async {
            stop.cancel();
            Ok(Origin::Imported)
        };
        assert!(!available(&stop, shutdown).await);
        assert!(!available(&stop, async { panic!() }).await);
    }
}
