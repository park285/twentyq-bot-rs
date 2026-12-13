use std::sync::LazyLock;
use std::time::Duration;

use envutil::Env;
use google_cloud_auth::credentials::{CacheableResource, Credentials};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::category::Category;
use crate::command::TopicRequest;
use crate::game::Topic;
use crate::topics;

mod auth;
mod metrics;
mod review;
mod stream;
#[cfg(test)]
mod tests;

const DEFAULT_MODEL: &str = "gemini-3.8-flash";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid Google generation configuration")]
    Config,
    #[error("Vertex authentication failed")]
    Auth,
    #[error("Google generation request failed")]
    Transport,
    #[error("Google generation deadline elapsed")]
    Timeout,
    #[error("Google generation returned HTTP {0}")]
    Http(reqwest::StatusCode),
    #[error("incomplete or invalid Google generation stream")]
    InvalidStream,
    #[error("Google generation response exceeds the bound")]
    TooLarge,
    #[error("Google generation output did not meet the task contract")]
    InvalidOutput,
    #[error("topic selection exhausted")]
    Exhausted,
}

impl From<reqwest::Error> for Error {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            Self::Timeout
        } else {
            Self::Transport
        }
    }
}

#[derive(Deserialize)]
struct Prompts {
    invariants: Vec<String>,
    generate_hints: TaskPrompt,
    select_topic: TaskPrompt,
}

#[derive(Deserialize)]
struct TaskPrompt {
    invariant_rules: Vec<String>,
    developer_role: String,
    developer_rules: Vec<String>,
}

static PROMPTS: LazyLock<Prompts> = LazyLock::new(|| {
    yaml_serde::from_str(include_str!("../assets/generation.yml"))
        .expect("embedded generation prompts must contain the hint and topic roles")
});

fn instructions(role: &TaskPrompt) -> String {
    PROMPTS
        .invariants
        .iter()
        .chain(&role.invariant_rules)
        .chain(std::iter::once(&role.developer_role))
        .chain(&role.developer_rules)
        .map(String::as_str)
        .chain([
            "Use stable facts only. Write in Korean. Search and external tools are unavailable.",
        ])
        .collect::<Vec<_>>()
        .join("\n")
}

enum Backend {
    Developer {
        key: HeaderValue,
        thinking: &'static str,
    },
    Vertex(Credentials),
}

impl Backend {
    const fn thinking(&self) -> &'static str {
        match self {
            Self::Developer { thinking, .. } => thinking,
            Self::Vertex(_) => "MEDIUM",
        }
    }

    async fn authorize(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder, Error> {
        match self {
            Self::Developer { key, .. } => Ok(request.header("x-goog-api-key", key.clone())),
            Self::Vertex(credentials) => {
                let CacheableResource::New {
                    data: mut headers, ..
                } = credentials
                    .headers(http::Extensions::new())
                    .await
                    .map_err(|_| Error::Auth)?
                else {
                    return Err(Error::Auth);
                };
                headers
                    .get_mut(AUTHORIZATION)
                    .filter(|value| !value.is_empty())
                    .ok_or(Error::Auth)?
                    .set_sensitive(true);
                Ok(request.headers(headers))
            }
        }
    }
}

fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

fn model_name(env: &Env, field: &str) -> Result<String, Error> {
    let model = env
        .parse_or(field, DEFAULT_MODEL.to_owned())
        .map_err(|_| Error::Config)?;
    if !valid_component(&model) || !model.starts_with("gemini-") || model == crate::decisions::MODEL
    {
        return Err(Error::Config);
    }
    Ok(model)
}

pub struct Vertex {
    client: reqwest::Client,
    timeout: Duration,
    backend: Backend,
    endpoint: String,
    model: String,
    totals: metrics::Totals,
    reviews: review::Totals,
}

impl Vertex {
    pub(crate) fn for_bot(
        env: &Env,
        decisions: &crate::decisions::Decisions,
    ) -> Result<Self, Error> {
        match env.get("LLM_PROVIDER").map(str::trim) {
            Some("vertex") => return Self::from_env(env),
            Some("gemini") | None => (),
            _ => return Err(Error::Config),
        }
        let model = model_name(env, "CHAT_MODEL")?;
        let thinking = match env.get("GEMINI_THINKING_LEVEL").map(str::trim) {
            None | Some("low") => "LOW",
            Some("medium") => "MEDIUM",
            Some("high") => "HIGH",
            _ => return Err(Error::Config),
        };
        let timeout = crate::workers::model_timeout(env).map_err(|_| Error::Config)?;
        let (client, key) = decisions.gemini_transport();
        let endpoint = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{model}:streamGenerateContent?alt=sse"
        );
        Ok(Self {
            client,
            timeout,
            backend: Backend::Developer { key, thinking },
            endpoint,
            model,
            totals: metrics::Totals::default(),
            reviews: review::Totals::default(),
        })
    }

    pub(crate) const fn transport(&self) -> &'static str {
        match self.backend {
            Backend::Developer { .. } => "Gemini Decisions API / Gemini API",
            Backend::Vertex(_) => "Gemini Decisions API / Vertex AI",
        }
    }

    pub fn from_env(env: &Env) -> Result<Self, Error> {
        let file = env
            .require("GOOGLE_APPLICATION_CREDENTIALS")
            .map_err(|_| Error::Auth)?;
        let credentials = auth::credentials(std::path::Path::new(file))?;
        Self::new(env, credentials)
    }

    pub fn new(env: &Env, credentials: Credentials) -> Result<Self, Error> {
        let project = env
            .require("GOOGLE_CLOUD_PROJECT")
            .map_err(|_| Error::Config)?;
        let read = |key| env.parse::<String>(key).map_err(|_| Error::Config);
        let model = model_name(env, "VERTEX_MODEL")?;
        if read("LLM_PROVIDER")?.is_some_and(|v| v != "vertex")
            || read("GOOGLE_CLOUD_LOCATION")?.is_some_and(|v| !v.eq_ignore_ascii_case("global"))
            || !valid_component(project)
        {
            return Err(Error::Config);
        }
        let timeout = crate::workers::model_timeout(env).map_err(|_| Error::Config)?;
        let client = reqwest::Client::builder()
            .https_only(true)
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .build()?;
        let endpoint = format!(
            "https://aiplatform.googleapis.com/v1/projects/{project}/locations/global/publishers/google/models/{model}:streamGenerateContent?alt=sse"
        );
        Ok(Self {
            client,
            timeout,
            backend: Backend::Vertex(credentials),
            endpoint,
            model,
            totals: metrics::Totals::default(),
            reviews: review::Totals::default(),
        })
    }

    pub(crate) fn write_metrics(&self, text: &mut String) -> std::fmt::Result {
        let provider = match self.backend {
            Backend::Developer { .. } => "gemini",
            Backend::Vertex(_) => "vertex",
        };
        self.totals.render(text, provider)?;
        self.reviews.render(text)
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    fn request(&self, system: &str, input: &str, schema: &Value) -> Value {
        json!({
            "systemInstruction": {"parts": [{"text": system}]},
            "contents": [{"role": "user", "parts": [{"text": input}]}],
            "generationConfig": {
                "responseMimeType": "application/json",
                "responseJsonSchema": schema,
                "thinkingConfig": {"thinkingLevel": self.backend.thinking(), "includeThoughts": false}
            }
        })
    }

    async fn generate(&self, system: &str, input: &Value, schema: &Value) -> Result<Value, Error> {
        let request = self.request(system, &input.to_string(), schema);
        self.output(system, request, self.timeout).await
    }

    async fn output(
        &self,
        system: &str,
        request: Value,
        timeout: Duration,
    ) -> Result<Value, Error> {
        let raw = tokio::time::timeout(timeout, self.send(request))
            .await
            .map_err(|_| Error::Timeout)??;
        let value = jsonv::from_str::<Value>(&raw).map_err(|_| Error::InvalidOutput)?;
        if !safe_output(&value, system) {
            return Err(Error::InvalidOutput);
        }
        Ok(value)
    }

    async fn send(&self, request: Value) -> Result<String, Error> {
        let request_builder = self
            .backend
            .authorize(self.client.post(&self.endpoint))
            .await?;
        self.totals.start();
        let mut response = request_builder
            .header(CONTENT_TYPE, "application/json")
            .body(request.to_string())
            .send()
            .await?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(Error::Http(response.status()));
        }
        if !response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"))
            })
        {
            return Err(Error::InvalidStream);
        }
        let mut stream = stream::Stream::default();
        while let Some(chunk) = response.chunk().await? {
            stream.feed(&chunk)?;
        }
        self.totals.record(stream.usage);
        stream.finish()
    }

    pub(crate) async fn hint(&self, topic: &Topic) -> Result<String, Error> {
        let schema = json!({
            "type":"object","additionalProperties":false, "required":["hints","thought_signature"],
            "properties":{"hints":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":3},
                          "thought_signature":{"type":"string"}}
        });
        let input = json!({"target": topic.name, "category": topic.category, "details": topic.model_details(true)});
        let value = self
            .generate(&instructions(&PROMPTS.generate_hints), &input, &schema)
            .await?;
        hint_from(value, topic)
    }

    pub(crate) async fn select(
        &self,
        request: TopicRequest,
        mut banned: Vec<String>,
    ) -> Result<Topic, Error> {
        let category = match request {
            TopicRequest::Specific(category) => category.key(),
            _ => "",
        };
        let excluded = Category::ALL
            .into_iter()
            .filter(|c| *c == Category::Movie && request == TopicRequest::Default)
            .collect::<Vec<_>>();
        let system = instructions(&PROMPTS.select_topic);
        for _ in 0..4 {
            let input = json!({"requested_category": category, "excluded_categories":excluded, "banned_topics":banned});
            let value = self.generate(&system, &input, &topic_schema()).await?;
            let topic = topic_from(value)?;
            if request.allows(topic.category)
                && topics::eligible(&topic)
                && !banned
                    .iter()
                    .any(|v| v.trim().to_lowercase() == topic.name.to_lowercase())
            {
                return Ok(topic);
            }
            banned.push(topic.name);
        }
        Err(Error::Exhausted)
    }
}

fn safe_output(value: &Value, system: &str) -> bool {
    match value {
        Value::String(s) => {
            !crate::guard::leaks(s)
                && !system
                    .lines()
                    .any(|line| !line.is_empty() && s.contains(line))
        }
        Value::Array(items) => items.iter().all(|v| safe_output(v, system)),
        Value::Object(map) => map.values().all(|v| safe_output(v, system)),
        _ => true,
    }
}

fn hint_from(value: Value, topic: &Topic) -> Result<String, Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Hints {
        hints: Vec<String>,
        #[serde(rename = "thought_signature")]
        _signature: String,
    }
    let response: Hints = serde_json::from_value(value).map_err(|_| Error::InvalidOutput)?;
    if !(1..=3).contains(&response.hints.len()) {
        return Err(Error::InvalidOutput);
    }
    let first = response
        .hints
        .iter()
        .map(|v| v.trim())
        .find(|v| !v.is_empty())
        .ok_or(Error::InvalidOutput)?;
    if !first.chars().any(|ch| ('가'..='힣').contains(&ch)) || first.contains("://") {
        return Err(Error::InvalidOutput);
    }
    let key = crate::guard::compact(first);
    let restricted = ["aliases", "avoid_hints"]
        .into_iter()
        .filter_map(|name| topic.details.get(name).and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
        .chain(std::iter::once(topic.name.as_str()));
    if restricted
        .map(crate::guard::compact)
        .any(|s| !s.is_empty() && key.contains(&s))
    {
        return Err(Error::InvalidOutput);
    }
    Ok(first.to_owned())
}

fn topic_schema() -> Value {
    let list = |max| json!({"type":"array","items":{"type":"string"},"maxItems":max});
    json!({
        "type":"object","additionalProperties":false,"required":["name","category","details"],
        "properties":{
            "name":{"type":"string"}, "category":{"type":"string","enum":Category::ALL},
            "details":{"type":"object","additionalProperties":false,"required":["summary","attributes","aliases","avoid_hints"],
                "properties":{"summary":{"type":"string"},"attributes":list(6),"aliases":list(4),"avoid_hints":list(3)}}
        }
    })
}

fn topic_from(value: Value) -> Result<Topic, Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Generated {
        name: String,
        category: Category,
        details: Details,
    }
    #[derive(Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    struct Details {
        summary: String,
        attributes: Vec<String>,
        aliases: Vec<String>,
        avoid_hints: Vec<String>,
    }
    let generated: Generated = serde_json::from_value(value).map_err(|_| Error::InvalidOutput)?;
    let details = generated.details;
    if details.attributes.len() > 6 || details.aliases.len() > 4 || details.avoid_hints.len() > 3 {
        return Err(Error::InvalidOutput);
    }
    let Value::Object(details) = serde_json::to_value(details).map_err(|_| Error::InvalidOutput)?
    else {
        return Err(Error::InvalidOutput);
    };
    Ok(Topic {
        name: generated.name.trim().into(),
        category: generated.category,
        details,
    })
}
