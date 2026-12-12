use std::time::Duration;

use envutil::{Env, SecretString};
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};

use crate::game::{Exchange, Scale, Topic, Verdict};
use questions::Batch;

pub mod calibration;
mod metrics;
mod questions;
mod response;

#[cfg(test)]
pub(crate) mod tests;

pub const MODEL: &str = "gemini-decision-1";
const ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta/decisions";
const MAX_REQUEST: usize = 240 * 1024;
const MAX_RESPONSE: usize = 32 * 1024;
const API_KEY: &str = "TWENTYQ_GEMINI_API_KEY";
const GEMINI_KEY: &str = "GEMINI_API_KEY";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid decision configuration")]
    Config(#[from] envutil::Error),
    #[error("missing or invalid Gemini API key")]
    ApiKey,
    #[error("decision thresholds must be finite probabilities greater than zero")]
    Threshold,
    #[error("unsupported three-judge consensus policy")]
    Consensus,
    #[error("invalid decision timeout")]
    InvalidTimeout,
    #[error("invalid decision input")]
    InvalidInput,
    #[error("decision transport timed out")]
    Timeout,
    #[error("decision transport failed")]
    Transport,
    #[error("decision API returned HTTP {0}")]
    Http(StatusCode),
    #[error("decision input blocked by Google")]
    Blocked,
    #[error("decision response exceeds size limit")]
    TooLarge,
    #[error("decision response does not match the request")]
    InvalidResponse,
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Transport
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Thresholds {
    scope: f64,
    answer: f64,
    accept: f64,
    other_verdict: f64,
    consensus: Consensus,
}

impl Thresholds {
    pub fn new(scope: f64, answer: f64, accept: f64, other_verdict: f64) -> Result<Self, Error> {
        if [scope, answer, accept, other_verdict]
            .into_iter()
            .all(|p| p > 0.0 && p <= 1.0)
        {
            Ok(Self {
                scope,
                answer,
                accept,
                other_verdict,
                consensus: Consensus::default(),
            })
        } else {
            Err(Error::Threshold)
        }
    }

    pub fn from_env(env: &Env) -> Result<Self, Error> {
        let required = |name| env.parse::<f64>(name)?.ok_or(Error::Threshold);
        let mut thresholds = Self::new(
            required("TWENTYQ_DECISION_SCOPE_MIN")?,
            required("TWENTYQ_DECISION_ANSWER_MIN")?,
            required("TWENTYQ_DECISION_ACCEPT_MIN")?,
            required("TWENTYQ_DECISION_VERDICT_MIN")?,
        )?;
        thresholds.consensus = Consensus::load(env)?;
        Ok(thresholds)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Assessment<T> {
    Judged(T),
    Invalid,
    PolicyViolation,
    ResearchRequired,
    Abstained,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Vote {
    pub verdict: Verdict,
    pub confidence: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Panel {
    pub identity: Vote,
    pub alias: Vote,
    pub boundary: Vote,
    consensus: Consensus,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
struct Consensus {
    accept: usize,
    close: usize,
    dispute: Verdict,
}

impl Default for Consensus {
    fn default() -> Self {
        Self {
            accept: 2,
            close: 2,
            dispute: Verdict::Reject,
        }
    }
}

impl Consensus {
    fn load(env: &Env) -> Result<Self, Error> {
        let accept = env.parse_or("TWENTYQ_LLM_VERIFY_ACCEPT_THRESHOLD", 2usize)?;
        let close = env.parse_or("TWENTYQ_LLM_VERIFY_CLOSE_THRESHOLD", 2usize)?;
        if !env
            .bool("TWENTYQ_LLM_VERIFY_CONSENSUS_ENABLED")?
            .unwrap_or(true)
            || env.parse_or("TWENTYQ_LLM_VERIFY_JUDGE_COUNT", 3usize)? != 3
            || !(1..=3).contains(&accept)
            || !(1..=3).contains(&close)
        {
            return Err(Error::Consensus);
        }
        let dispute = match env
            .get("TWENTYQ_LLM_VERIFY_DISPUTE_POLICY")
            .unwrap_or("REJECT")
            .trim()
            .to_ascii_uppercase()
            .as_str()
        {
            "REJECT" => Verdict::Reject,
            "CLOSE" => Verdict::Close,
            _ => return Err(Error::Consensus),
        };
        Ok(Self {
            accept,
            close,
            dispute,
        })
    }
}

impl Panel {
    pub fn verdict(&self) -> Verdict {
        let votes = [self.identity, self.alias, self.boundary];
        let accepted = votes
            .iter()
            .filter(|v| v.verdict == Verdict::Accept)
            .count();
        let near = votes
            .iter()
            .filter(|v| v.verdict != Verdict::Reject)
            .count();
        if accepted >= self.consensus.accept {
            Verdict::Accept
        } else if near >= self.consensus.close {
            Verdict::Close
        } else if near < 2 {
            Verdict::Reject
        } else {
            self.consensus.dispute
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
pub struct Usage {
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Evaluation<T> {
    pub result: Assessment<T>,
    pub usage: Option<Usage>,
}

pub struct Decisions {
    totals: metrics::Totals,
    client: Client,
    key: HeaderValue,
    thresholds: Thresholds,
    #[cfg(test)]
    test_endpoint: Option<String>,
}

impl Decisions {
    pub fn from_env(env: &Env) -> Result<Self, Error> {
        let ((Some(key), None) | (None, Some(key))) =
            (env.secret(API_KEY)?, env.secret(GEMINI_KEY)?)
        else {
            return Err(Error::ApiKey);
        };
        let timeout = crate::workers::model_timeout(env).map_err(|_| Error::InvalidTimeout)?;
        Self::with_timeout(&key, Thresholds::from_env(env)?, timeout)
    }

    pub(crate) fn gemini_transport(&self) -> (Client, HeaderValue) {
        (self.client.clone(), self.key.clone())
    }

    pub fn new(key: &SecretString, thresholds: Thresholds) -> Result<Self, Error> {
        Self::with_timeout(key, thresholds, Duration::from_secs(60))
    }

    fn with_timeout(
        key: &SecretString,
        thresholds: Thresholds,
        timeout: Duration,
    ) -> Result<Self, Error> {
        let client = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(timeout)
            .build()?;
        if key.is_empty() || key.expose().chars().any(char::is_whitespace) {
            return Err(Error::ApiKey);
        }
        let mut key = HeaderValue::from_str(key.expose()).map_err(|_| Error::ApiKey)?;
        key.set_sensitive(true);
        Ok(Self {
            totals: metrics::Totals::default(),
            client,
            key,
            thresholds,
            #[cfg(test)]
            test_endpoint: None,
        })
    }

    pub async fn answer(
        &self,
        topic: &Topic,
        question: &str,
        history: &[Exchange<'_>],
    ) -> Result<Evaluation<Scale>, Error> {
        let batch = Batch::property(topic, question, history)?;
        let result = self
            .evaluate(&batch)
            .await
            .and_then(|response| response.answer(self.thresholds));
        self.totals.observe(&result);
        result
    }

    pub async fn verify(&self, topic: &Topic, guess: &str) -> Result<Evaluation<Panel>, Error> {
        let batch = Batch::guess(topic, guess)?;
        let result = self
            .evaluate(&batch)
            .await
            .and_then(|response| response.guess(self.thresholds));
        self.totals.observe(&result);
        result
    }

    pub fn write_metrics(&self, text: &mut String) -> std::fmt::Result {
        self.totals.render(text)
    }

    async fn evaluate(&self, batch: &Batch) -> Result<response::Validated, Error> {
        let endpoint = ENDPOINT;
        #[cfg(test)]
        let endpoint = self.test_endpoint.as_deref().unwrap_or(endpoint);
        let payload = serde_json::to_vec(batch).map_err(|_| Error::InvalidInput)?;
        if payload.len() > MAX_REQUEST {
            return Err(Error::InvalidInput);
        }
        self.totals
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let response = self
            .client
            .post(endpoint)
            .header("x-goog-api-key", self.key.clone())
            .header(CONTENT_TYPE, "application/json")
            .body(payload)
            .send()
            .await?;
        let status = response.status();
        if status != StatusCode::OK && status != StatusCode::BAD_REQUEST {
            return Err(Error::Http(status));
        }
        let bytes = read_body(response).await?;
        if status == StatusCode::BAD_REQUEST {
            return Err(response::bad_request(&bytes));
        }
        response::validate(&batch.questions, &bytes)
    }
}

async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>, Error> {
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE as u64)
    {
        return Err(Error::TooLarge);
    }
    if !response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
        })
    {
        return Err(Error::InvalidResponse);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > MAX_RESPONSE - bytes.len() {
            return Err(Error::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
