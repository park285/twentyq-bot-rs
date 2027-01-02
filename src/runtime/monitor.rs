use super::Service;
use super::error::Error;
use super::ingress::{Reply, response};
use crate::store::Store;
use crate::workers::Workers;
use bytes::Bytes;
use envutil::{Env, SecretString};
use http::{Method, Request, StatusCode, header};
use http_body_util::Full;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::SystemTime;
use tokio::net::TcpListener;
use tokio::time::MissedTickBehavior;
use workercontract::{
    ProfileFileChecker, QUEUE_SAMPLE_INTERVAL, QUEUE_SAMPLE_TIMEOUT, Registry, RegistryBuilder,
    SampleTime,
};

const MIN_NON_LOOPBACK_TOKEN_BYTES: usize = 32;

struct Endpoint {
    address: SocketAddr,
    token: SecretString,
}

pub(super) struct Monitor {
    endpoint: Option<Endpoint>,
    registry: Registry,
    checker: Arc<ProfileFileChecker>,
}

impl Monitor {
    pub fn new(env: &Env, workers: &Workers, store: &Store) -> Result<Self, Error> {
        let endpoint = if env.bool("METRICS_ENABLED")?.unwrap_or(false) {
            let address = env.parse_or(
                "TWENTYQ_METRICS_ADDR",
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40259),
            )?;
            let allow_non_loopback = env
                .bool("TWENTYQ_METRICS_ALLOW_NON_LOOPBACK")?
                .unwrap_or(false);
            let token = env
                .secret("TWENTYQ_METRICS_AUTH_TOKEN")?
                .ok_or(Error::Config)?;
            let loopback = address.ip().to_canonical().is_loopback();
            let weak_remote = (!loopback || allow_non_loopback)
                && token.expose().len() < MIN_NON_LOOPBACK_TOKEN_BYTES;
            if token.is_empty()
                || token.expose().chars().any(char::is_whitespace)
                || (!loopback && !allow_non_loopback)
                || weak_remote
                || address.port() == 0
            {
                return Err(Error::Config);
            }
            Some(Endpoint { address, token })
        } else {
            None
        };
        let checker = Arc::new(ProfileFileChecker::new(&workers.profile, SystemTime::now()));
        let mut builder = RegistryBuilder::new(workers.profile.clone(), Arc::clone(&checker));
        for entry in store.activity.registrations() {
            builder.register(entry).map_err(|_| Error::Config)?;
        }
        let registry = builder.seal().map_err(|_| Error::Config)?;
        Ok(Self {
            endpoint,
            registry,
            checker,
        })
    }

    pub async fn bind(&self) -> Result<Option<TcpListener>, Error> {
        let Some(settings) = &self.endpoint else {
            return Ok(None);
        };
        Ok(Some(
            TcpListener::bind(settings.address)
                .await
                .map_err(Error::Listen)?,
        ))
    }
}

impl Service {
    pub(super) async fn sample_queues(self: Arc<Self>) -> Result<(), Error> {
        let mut sample =
            tokio::time::interval(QUEUE_SAMPLE_INTERVAL.min(self.workers.replies.poll));
        sample.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let check = self.monitor.checker.run();
        tokio::pin!(check);
        loop {
            tokio::select! {
                ()=self.stop.cancelled()=>return Ok(()),
                ()=&mut check=>return Err(Error::Task),
                _=sample.tick()=>self.store.sample(self.workers.replies.sample.min(QUEUE_SAMPLE_TIMEOUT)).await,
            }
        }
    }

    pub(super) fn diagnostics<B>(&self, request: &Request<B>) -> Reply {
        let Some(settings) = &self.monitor.endpoint else {
            return response(StatusCode::NOT_FOUND, "");
        };
        if request.method() != Method::GET {
            return response(StatusCode::METHOD_NOT_ALLOWED, "");
        }
        let mut authorization = request.headers().get_all(header::AUTHORIZATION).iter();
        let credential = authorization
            .next()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        if authorization.next().is_some()
            || !credential.is_some_and(|v| httputil::constant_time_eq(v, settings.token.expose()))
        {
            return response(StatusCode::UNAUTHORIZED, "");
        }
        self.store
            .activity
            .with_sample(|| match request.uri().path() {
                "/diagnostics/workers" => match self.monitor.registry.response(SampleTime::now()) {
                    Ok(data) => data.map(Full::new),
                    Err(_) => response(StatusCode::INTERNAL_SERVER_ERROR, ""),
                },
                "/metrics" => self
                    .metrics()
                    .unwrap_or_else(|_| response(StatusCode::INTERNAL_SERVER_ERROR, "")),
                _ => response(StatusCode::NOT_FOUND, ""),
            })
    }

    fn metrics(&self) -> Result<Reply, std::fmt::Error> {
        let mut text = String::new();
        self.monitor
            .registry
            .write_prometheus(&mut text, SampleTime::now())?;
        self.store.activity.render(&mut text)?;
        self.bot.write_metrics(&mut text)?;
        let mut response = http::Response::new(Full::new(Bytes::from(text)));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
        );
        Ok(response)
    }
}
