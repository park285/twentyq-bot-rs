use envutil::Env;
use llm::{ErrorKind, anthropic, openai};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use serde_json::Value;

use super::{
    error::Error,
    metrics,
    output::{has_media_type, parse_output},
    stream,
};
use crate::model::valid_component;

#[cfg(test)]
mod tests;

const MAX_OUTPUT_TOKENS: u32 = 4096;

enum Api {
    OpenAi,
    Anthropic { workspace: Option<HeaderValue> },
}

pub(super) struct External {
    api: Api,
    endpoint: reqwest::Url,
    authorization: HeaderValue,
    pub(super) model: String,
    pub(super) totals: metrics::Totals,
}

const fn protocol_error(kind: ErrorKind) -> Error {
    match kind {
        ErrorKind::InvalidRequest => Error::Config,
        ErrorKind::Refused => Error::Blocked,
        ErrorKind::Limit => Error::Truncated,
        ErrorKind::InvalidResponse | ErrorKind::Incomplete | ErrorKind::Provider => {
            Error::InvalidStream
        }
    }
}

fn authorization(env: &Env, field: &'static str) -> Result<HeaderValue, Error> {
    let key = env
        .secret(field)
        .map_err(|_| Error::Config)?
        .ok_or(Error::Config)?;
    if key.is_empty() || !key.expose().bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(Error::Config);
    }
    let mut header = HeaderValue::from_maybe_shared(format!("Bearer {}", key.expose()))
        .map_err(|_| Error::Config)?;
    header.set_sensitive(true);
    Ok(header)
}

fn workspace_id(env: &Env) -> Result<Option<HeaderValue>, Error> {
    let Some(id) = env
        .parse::<String>("ANTHROPIC_WORKSPACE_ID")
        .map_err(|_| Error::Config)?
    else {
        return Ok(None);
    };
    if !valid_component(&id) {
        return Err(Error::Config);
    }
    HeaderValue::from_str(&id)
        .map(Some)
        .map_err(|_| Error::Config)
}

impl External {
    pub(super) fn load(env: &Env, google: &str) -> Result<Option<Self>, Error> {
        let provider = if env.var_os("TOPIC_PROVIDER").is_some() {
            env.require("TOPIC_PROVIDER").map_err(|_| Error::Config)?
        } else {
            google
        };
        if provider != "anthropic" && env.var_os("ANTHROPIC_WORKSPACE_ID").is_some() {
            return Err(Error::Config);
        }
        if provider == google {
            if env.var_os("TOPIC_MODEL").is_some() {
                return Err(Error::Config);
            }
            return Ok(None);
        }
        let (api, endpoint, key) = match provider {
            "openai" => (
                Api::OpenAi,
                "https://api.openai.com/v1/responses",
                "OPENAI_API_KEY",
            ),
            "anthropic" => (
                Api::Anthropic {
                    workspace: workspace_id(env)?,
                },
                "https://api.anthropic.com/v1/messages",
                "ANTHROPIC_API_KEY",
            ),
            _ => return Err(Error::Config),
        };
        let model = env.require("TOPIC_MODEL").map_err(|_| Error::Config)?;
        if !valid_component(model)
            || model.starts_with("gemini-")
            || model.starts_with("claude-") != matches!(api, Api::Anthropic { .. })
        {
            return Err(Error::Config);
        }
        Ok(Some(Self {
            api,
            endpoint: reqwest::Url::parse(endpoint).expect("fixed topic API URL"),
            authorization: authorization(env, key)?,
            model: model.to_owned(),
            totals: metrics::Totals::default(),
        }))
    }

    pub(super) const fn name(&self) -> &'static str {
        match self.api {
            Api::OpenAi => "openai",
            Api::Anthropic { .. } => "anthropic",
        }
    }

    pub(super) async fn generate(
        &self,
        client: &reqwest::Client,
        system: &str,
        input: &str,
        schema: Value,
    ) -> Result<Value, Error> {
        let mut request = client
            .post(self.endpoint.clone())
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/json")
            .header(AUTHORIZATION, self.authorization.clone());
        let body = match &self.api {
            Api::OpenAi => {
                openai::structured_request(&self.model, system, input, schema, MAX_OUTPUT_TOKENS)
                    .map_err(|error| protocol_error(error.kind()))?
            }
            Api::Anthropic { workspace } => {
                request = request.header("anthropic-version", anthropic::API_VERSION);
                if let Some(id) = workspace {
                    request = request.header("anthropic-workspace-id", id.clone());
                }
                anthropic::structured_request(&self.model, system, input, schema, MAX_OUTPUT_TOKENS)
                    .map_err(|error| protocol_error(error.kind()))?
            }
        };
        self.totals.start();
        let response = request.body(body.to_string()).send().await?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(Error::Http(response.status()));
        }
        if !has_media_type(&response, "application/json") {
            return Err(Error::InvalidStream);
        }
        let bytes = httputil::read_limited(reqwest::Body::from(response), stream::MAX_WIRE as u64)
            .await
            .map_err(|error| match error {
                httputil::ReadError::TooLarge { .. } => Error::TooLarge,
                httputil::ReadError::Body(error) => error.into(),
            })?;
        let record = |usage| self.totals.record_external(usage);
        let raw = match self.api {
            Api::OpenAi => openai::structured_response_with_usage(&bytes, record)
                .map_err(|error| protocol_error(error.kind()))?,
            Api::Anthropic { .. } => anthropic::structured_response_with_usage(&bytes, record)
                .map_err(|error| protocol_error(error.kind()))?,
        };
        if raw.len() > stream::MAX_VISIBLE {
            return Err(Error::TooLarge);
        }
        let value = parse_output(&raw, system)?;
        if value["details"].get("place_kind").is_none() {
            return Err(Error::InvalidOutput);
        }
        Ok(value)
    }
}
