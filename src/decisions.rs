use std::time::Duration;

use crate::model::Timeout;

use envutil::{Env, SecretString};
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};

use crate::game::judgment::{Consensus, GuessEvidence, PrimaryGuess, PropertyEvidence, Resolved};
pub use crate::game::judgment::{GuessVerdict, Panel, Vote};
use crate::game::{Exchange, Scale, Topic, Verdict};
use questions::Batch;

pub mod calibration;
mod failure;
#[cfg(test)]
pub(crate) use failure::Cause;
pub(crate) use failure::FailedJudgment;
mod metrics;
mod questions;
mod response;
pub(crate) use response::PropertyTrace;

#[cfg(test)]
pub(crate) mod tests;

pub use crate::model::DECISION_MODEL as MODEL;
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

#[derive(Clone, Copy, Debug, Serialize)]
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
        Self::new(
            required("TWENTYQ_DECISION_SCOPE_MIN")?,
            required("TWENTYQ_DECISION_ANSWER_MIN")?,
            required("TWENTYQ_DECISION_ACCEPT_MIN")?,
            required("TWENTYQ_DECISION_VERDICT_MIN")?,
        )?
        .with_consensus_from_env(env)
    }

    pub fn with_consensus_from_env(mut self, env: &Env) -> Result<Self, Error> {
        self.consensus = Consensus::load(env)?;
        Ok(self)
    }
}

impl<T> Resolved<T> {
    pub(crate) fn into_assessment(self) -> Assessment<T> {
        match self {
            Self::Judged(value) => Assessment::Judged(value),
            Self::Invalid => Assessment::Invalid,
            Self::PolicyViolation => Assessment::PolicyViolation,
            Self::ResearchRequired => Assessment::ResearchRequired,
        }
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

type Classifier<T, E> =
    fn(&response::Validated, Thresholds) -> Result<response::Route<T, E>, Error>;

pub(crate) enum Outcome<T, E> {
    Final(Resolved<T>),
    Review(E, String),
}

pub(crate) enum HintOutcome {
    Judged(Vec<(String, Scale)>),
    Review {
        question: String,
        evidence: PropertyEvidence,
        input: String,
    },
    Declined,
}

pub(crate) struct Screening<T, E> {
    pub evaluation: Evaluation<T>,
    pub outcome: Outcome<T, E>,
    response: response::Validated,
    thresholds: Thresholds,
}

impl Screening<Scale, PropertyEvidence> {
    pub(crate) fn into_trace(self, review_model: Option<&str>) -> PropertyTrace {
        self.response.into_trace(self.thresholds, review_model)
    }
}

pub struct Decisions {
    totals: metrics::Totals,
    pub(crate) timeout: Timeout,
    decision_timeout: Duration,
    client: Client,
    key: HeaderValue,
    thresholds: Thresholds,
    #[cfg(test)]
    test_endpoint: Option<String>,
    #[cfg(test)]
    pub(crate) replay_limits: Vec<(f64, f64)>,
}

impl Decisions {
    pub fn from_env(env: &Env) -> Result<Self, Error> {
        Self::configured(env, Timeout::load(env).ok_or(Error::InvalidTimeout)?)
    }

    pub(crate) fn configured(env: &Env, timeout: Timeout) -> Result<Self, Error> {
        let ((Some(key), None) | (None, Some(key))) =
            (env.secret(API_KEY)?, env.secret(GEMINI_KEY)?)
        else {
            return Err(Error::ApiKey);
        };
        Self::with_timeout(&key, Thresholds::from_env(env)?, timeout)
    }

    pub(crate) fn gemini_transport(&self) -> (Client, HeaderValue) {
        (self.client.clone(), self.key.clone())
    }

    pub fn new(key: &SecretString, thresholds: Thresholds) -> Result<Self, Error> {
        Self::with_timeout(key, thresholds, Timeout::DEFAULT)
    }

    fn with_timeout(
        key: &SecretString,
        thresholds: Thresholds,
        timeout: Timeout,
    ) -> Result<Self, Error> {
        let client = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(timeout.duration())
            .build()?;
        if key.is_empty() || key.expose().chars().any(char::is_whitespace) {
            return Err(Error::ApiKey);
        }
        let mut key = HeaderValue::from_str(key.expose()).map_err(|_| Error::ApiKey)?;
        key.set_sensitive(true);
        Ok(Self {
            totals: metrics::Totals::default(),
            timeout,
            decision_timeout: timeout.duration().min(crate::model::DECISION_TIMEOUT),
            client,
            key,
            thresholds,
            #[cfg(test)]
            test_endpoint: None,
            #[cfg(test)]
            replay_limits: Vec::new(),
        })
    }

    pub async fn answer(
        &self,
        topic: &Topic,
        question: &str,
        history: &[Exchange<'_>],
    ) -> Result<Evaluation<Scale>, Error> {
        Ok(self
            .screen_property(topic, question, history)
            .await?
            .evaluation)
    }

    pub async fn verify(
        &self,
        topic: &Topic,
        guess: &str,
    ) -> Result<Evaluation<GuessVerdict>, Error> {
        let evaluation = self.screen_guess(topic, guess).await?.evaluation;
        Ok(Evaluation {
            result: match evaluation.result {
                Assessment::Judged(PrimaryGuess::Panel(panel)) => {
                    Assessment::Judged(GuessVerdict::Panel(panel))
                }
                Assessment::Judged(PrimaryGuess::Definite { verdict, .. }) => {
                    Assessment::Judged(GuessVerdict::Definite(verdict))
                }
                Assessment::Abstained => Assessment::Abstained,
                Assessment::Invalid => Assessment::Invalid,
                Assessment::PolicyViolation => Assessment::PolicyViolation,
                Assessment::ResearchRequired => Assessment::ResearchRequired,
            },
            usage: evaluation.usage,
        })
    }

    pub(crate) async fn screen_property(
        &self,
        topic: &Topic,
        question: &str,
        history: &[Exchange<'_>],
    ) -> Result<Screening<Scale, PropertyEvidence>, Error> {
        let thresholds = self.thresholds;
        #[cfg(test)]
        let thresholds = match self.replay_limits.get(history.len()) {
            Some(&(scope, answer)) => Thresholds {
                scope,
                answer,
                ..thresholds
            },
            None => thresholds,
        };
        self.screen(
            Batch::property(topic, question, history)?,
            thresholds,
            response::Validated::property_route,
        )
        .await
    }

    pub(crate) async fn screen_guess(
        &self,
        topic: &Topic,
        guess: &str,
    ) -> Result<Screening<PrimaryGuess, GuessEvidence>, Error> {
        self.screen(
            Batch::guess(topic, guess)?,
            self.thresholds,
            response::Validated::guess_route,
        )
        .await
    }

    pub(crate) async fn screen_hint(
        &self,
        topic: &Topic,
        candidates: &[String],
        history: &[Exchange<'_>],
    ) -> Result<HintOutcome, Error> {
        let batch = Batch::hint(topic, candidates, history)?;
        let mut selected = None;
        let evaluation = self.evaluate(&batch).await.and_then(|response| {
            let routes = response.hint_routes(candidates.len(), self.thresholds)?;
            let (assessment, outcome) = resolve_hint_routes(topic, candidates, history, &routes)?;
            selected = Some(outcome);
            Ok(response.evaluation(assessment))
        });
        self.totals.observe(&evaluation);
        evaluation?;
        selected.ok_or(Error::InvalidResponse)
    }

    async fn screen<T: Copy, E>(
        &self,
        batch: Batch,
        thresholds: Thresholds,
        route: Classifier<T, E>,
    ) -> Result<Screening<T, E>, Error> {
        let mut routed = None;
        let evaluation = self.evaluate(&batch).await.and_then(|response| {
            let decision = route(&response, thresholds)?;
            let assessment = decision.assessment();
            let evaluation = response.evaluation(assessment);
            routed = Some((decision, response));
            Ok(evaluation)
        });
        self.totals.observe(&evaluation);
        let evaluation = evaluation?;
        let (decision, response) = routed.ok_or(Error::InvalidResponse)?;
        let outcome = match decision {
            response::Route::Final(resolved) => Outcome::Final(resolved),
            response::Route::Review(evidence) => Outcome::Review(evidence, batch.input),
        };
        Ok(Screening {
            evaluation,
            outcome,
            response,
            thresholds,
        })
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
            .timeout(self.decision_timeout)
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

type HintResolution = (Assessment<Scale>, HintOutcome);

fn prioritize_last_hint(topic: &Topic, judged: &mut [(String, Scale)]) {
    let indirect = judged
        .iter()
        .enumerate()
        .filter(|(_, (question, _))| !topic.is_direct_hint(question));
    if let Some((index, _)) = indirect.min_by_key(|(_, (_, answer))| *answer != Scale::Yes) {
        judged[..=index].rotate_right(1);
    }
}

fn resolve_hint_routes(
    topic: &Topic,
    candidates: &[String],
    history: &[Exchange<'_>],
    routes: &[response::PropertyRoute],
) -> Result<HintResolution, Error> {
    let mut judged = Vec::new();
    let mut first_review = None;
    let mut declined = Assessment::Invalid;
    for (question, route) in candidates.iter().zip(routes) {
        match route {
            response::Route::Final(Resolved::Judged(scale)) => {
                judged.push((question.clone(), *scale));
            }
            response::Route::Review(evidence) => {
                if first_review.is_none() {
                    first_review = Some((question, *evidence));
                }
            }
            response::Route::Final(Resolved::PolicyViolation) => {
                declined = Assessment::PolicyViolation;
            }
            response::Route::Final(Resolved::ResearchRequired)
                if declined != Assessment::PolicyViolation =>
            {
                declined = Assessment::ResearchRequired;
            }
            response::Route::Final(Resolved::ResearchRequired | Resolved::Invalid) => (),
        }
    }
    if history.len() == crate::game::round::MAX_QUESTIONS && judged.len() > 1 {
        prioritize_last_hint(topic, &mut judged);
    }
    if let Some((_, first_scale)) = judged.first() {
        return Ok((
            Assessment::Judged(*first_scale),
            HintOutcome::Judged(judged),
        ));
    }
    if let Some((question, evidence)) = first_review {
        let input = Batch::property(topic, question, history)?.input;
        return Ok((
            Assessment::Abstained,
            HintOutcome::Review {
                question: question.clone(),
                evidence,
                input,
            },
        ));
    }
    Ok((declined, HintOutcome::Declined))
}
