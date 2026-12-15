use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::Full;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::{Error, Service};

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
        let mut serving = JoinSet::new();
        loop {
            tokio::select! {
                ()=self.stop.cancelled()=>break,
                Some(finished)=serving.join_next(),if !serving.is_empty()=>{finished.map_err(|_|Error::Task)?;}
                incoming = listener.accept(), if serving.len() < 64 => {
                    let (stream,remote)=incoming.map_err(|_| Error::Listener)?;
                    serving.spawn(Arc::clone(&self).http_connection(stream,remote.ip(),plane));
                }
            }
        }
        self.drain_connections(serving).await
    }

    async fn drain_connections(&self, mut serving: JoinSet<()>) -> Result<(), Error> {
        let drain = async {
            while let Some(done) = serving.join_next().await {
                done.map_err(|_| Error::Task)?;
            }
            Ok::<(), Error>(())
        };
        match timeout(self.workers.grace, drain).await {
            Ok(result) => result?,
            Err(_) => serving.shutdown().await,
        }
        Ok(())
    }
    async fn http_connection(
        self: Arc<Self>,
        stream: tokio::net::TcpStream,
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
