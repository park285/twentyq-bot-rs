use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::error::Error;
use crate::model::Timeout;
use crate::workers::{self, Workers};
use envutil::{Env, SecretString};
use iris_client::{Client, TransportKind};
use iris_h3::ServerOptions;

const H3_MAX_CONNECTIONS: NonZeroUsize = NonZeroUsize::new(256).expect("non-zero");

pub(super) struct Config {
    pub api: super::api::Api,
    pub workers: Workers,
    pub model_timeout: Timeout,
    pub iris: Client,
    pub webhook: SecretString,
    pub database: PathBuf,
    pub ingress: ServerOptions,
    pub probes: SocketAddr,
    pub health: Option<SocketAddr>,
}

impl Config {
    pub fn load(env: &Env) -> Result<Self, Error> {
        if env.bool("TWENTYQ_DECISION_REVIEW_ENABLED")? == Some(false) {
            return Err(Error::Config);
        }
        let workers = Workers::from_env(env)?;
        let model_timeout = Timeout::load(env).ok_or(workers::Error::Settings)?;
        workers.validate_llm(model_timeout.duration())?;
        let database = PathBuf::from(env.require("TWENTYQ_SQLITE_PATH")?);
        if !crate::message_templates::valid_game_path(&database) {
            return Err(Error::Config);
        }
        let probes = SocketAddr::new(
            env.parse_or("SERVER_HOST", IpAddr::V4(Ipv4Addr::LOCALHOST))?,
            env.parse_or("SERVER_PORT", 40258u16)?,
        );
        if !probes.ip().is_loopback() || probes.port() == 0 {
            return Err(Error::Config);
        }
        let health = env.parse::<SocketAddr>("TWENTYQ_HEALTH_ADDR")?;
        if health.is_some_and(|addr| !addr.ip().is_loopback() || addr.port() == 0 || addr == probes)
        {
            return Err(Error::Config);
        }
        let ingress = ingress(env, probes)?;
        let api = super::api::Api::load(env, ingress.address.ip().is_loopback())?;
        let webhook = env
            .secret("TWENTYQ_IRIS_WEBHOOK_TOKEN")?
            .ok_or(Error::Config)?;
        let iris = client(env)?;
        Ok(Self {
            api,
            workers,
            model_timeout,
            iris,
            webhook,
            database,
            ingress,
            probes,
            health,
        })
    }
}

fn ingress(env: &Env, default: SocketAddr) -> Result<ServerOptions, Error> {
    if !env.bool("TWENTYQ_H3_ENABLED")?.unwrap_or(true) {
        return Err(Error::Config);
    }
    let cert_file = PathBuf::from(env.require("TWENTYQ_H3_CERT_FILE")?);
    let key_file = PathBuf::from(env.require("TWENTYQ_H3_KEY_FILE")?);
    let address = env.parse_or("TWENTYQ_H3_ADDR", default)?;
    if !cert_file.is_absolute() || !key_file.is_absolute() || address.port() == 0 {
        return Err(Error::Config);
    }
    let mut options = ServerOptions::new(address, cert_file, key_file, H3_MAX_CONNECTIONS);
    options.header_read_timeout = Duration::from_secs(5);
    options.body_read_timeout = Some(Duration::from_secs(10));
    Ok(options)
}

fn client(env: &Env) -> Result<Client, Error> {
    let url = env.require("TWENTYQ_IRIS_BASE_URL")?;
    let transport = env.parse_or("TWENTYQ_IRIS_TRANSPORT", String::from("h3"))?;
    let transport = TransportKind::parse(&transport).map_err(|_| Error::Config)?;
    let seconds = env.parse_or("TWENTYQ_IRIS_HTTP_TIMEOUT_SECONDS", 10u64)?;
    if transport != TransportKind::H3
        || !url.starts_with("https://")
        || !(1..=15).contains(&seconds)
    {
        return Err(Error::Config);
    }
    let key = env.secret("TWENTYQ_IRIS_BOT_TOKEN")?.ok_or(Error::Config)?;
    let mut builder = Client::builder()
        .transport(transport)
        .timeout(Duration::from_secs(seconds))
        .base_url(url)
        .bot_token(key.expose().to_owned());
    if let Some(name) = env.parse::<String>("TWENTYQ_IRIS_H3_SERVER_NAME")? {
        builder = builder.h3_server_name(&name);
    }
    if let Some(ca) = env.secret("TWENTYQ_IRIS_H3_CA_FILE")? {
        if !Path::new(ca.expose()).is_absolute() {
            return Err(Error::Config);
        }
        builder = builder.h3_ca_cert_file(ca.expose());
    }
    builder.build().map_err(|_| Error::Config)
}
