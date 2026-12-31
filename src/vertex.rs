use std::sync::LazyLock;
use std::time::Duration;

use envutil::Env;
use google_cloud_auth::credentials::{CacheableResource, Credentials};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::category::Category;
use crate::command::{Question, TopicRequest};
use crate::game::round::{HintStage, Round};
use crate::game::{Exchange, PlaceKind, Scale, Topic, equality_key};
use crate::model::Timeout;
use crate::topics;

mod auth;
mod metrics;
mod review;
mod stream;
#[cfg(test)]
mod tests;
mod topic;

const DEFAULT_MODEL: &str = "gemini-helium";
const MAX_HINT_CHARS: usize = 120;
const UNNARROWED_HINTS: usize = 4;
const NARROWED_HINTS: usize = 3;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HintPlan {
    pub questions: Vec<String>,
    pub stage: HintStage,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid generation configuration")]
    Config,
    #[error("Vertex authentication failed")]
    Auth,
    #[error("Vertex credentials file rejected: {}", auth::reason(.0))]
    Credentials(#[source] envutil::ReadError),
    #[error("generation request failed")]
    Transport,
    #[error("generation deadline elapsed")]
    Timeout,
    #[error("generation returned HTTP {0}")]
    Http(reqwest::StatusCode),
    #[error("incomplete or invalid generation response")]
    InvalidStream,
    #[error("generation was blocked by the provider policy")]
    Blocked,
    #[error("generation stopped at the output token limit")]
    Truncated,
    #[error("generation response exceeds the bound")]
    TooLarge,
    #[error("generation output did not meet the task contract")]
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
    next_question: TaskPrompt,
    unnarrowed_hint_rule: String,
    stalled_hint_rule: String,
    final_hint_rule: String,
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
        .expect("embedded generation prompts must contain the question and topic roles")
});

fn instructions(role: &TaskPrompt, extra_rule: Option<&str>) -> String {
    PROMPTS
        .invariants
        .iter()
        .chain(&role.invariant_rules)
        .chain(std::iter::once(&role.developer_role))
        .chain(&role.developer_rules)
        .map(String::as_str)
        .chain(extra_rule)
        .chain([
            "Use stable facts only. Write in Korean. Search and external tools are unavailable.",
        ])
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum ThinkingLevel {
    #[default]
    Low,
    Medium,
    High,
}

impl ThinkingLevel {
    fn from_env(env: &Env) -> Result<Self, Error> {
        match env.get("GEMINI_THINKING_LEVEL").map(str::trim) {
            None | Some("low") => Ok(Self::Low),
            Some("medium") => Ok(Self::Medium),
            Some("high") => Ok(Self::High),
            _ => Err(Error::Config),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "LOW",
            Self::Medium => "MEDIUM",
            Self::High => "HIGH",
        }
    }

    const fn review_max_tokens(self) -> u32 {
        match self {
            Self::Low => 1024,
            Self::Medium => 4096,
            Self::High => 8192,
        }
    }
}

enum Backend {
    Developer(HeaderValue),
    Vertex(Credentials),
}

impl Backend {
    async fn authorize(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder, Error> {
        match self {
            Self::Developer(key) => {
                Ok(request.header(llm::gemini::endpoint::API_KEY_HEADER, key.clone()))
            }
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

pub(crate) fn valid_model_name(model: &str) -> bool {
    valid_component(model) && model.starts_with("gemini-") && !model.starts_with("gemini-decision-")
}

fn model_name(env: &Env, field: &str) -> Result<String, Error> {
    let model = env
        .parse_or(field, DEFAULT_MODEL.to_owned())
        .map_err(|_| Error::Config)?;
    if !valid_model_name(&model) {
        return Err(Error::Config);
    }
    Ok(model)
}

pub struct Vertex {
    client: reqwest::Client,
    timeout: Duration,
    backend: Backend,
    topic: Option<topic::External>,
    thinking: ThinkingLevel,
    endpoint: String,
    model: String,
    totals: metrics::Totals,
    hint_totals: metrics::Totals,
    reviews: review::Totals,
}

impl Vertex {
    pub(crate) fn for_bot(
        env: &Env,
        timeout: Timeout,
        transport: (reqwest::Client, HeaderValue),
    ) -> Result<Self, Error> {
        let thinking = ThinkingLevel::from_env(env)?;
        match env.get("LLM_PROVIDER").map(str::trim) {
            Some("vertex") => return Self::authenticated(env, timeout),
            Some("gemini") | None => (),
            _ => return Err(Error::Config),
        }
        let model = model_name(env, "CHAT_MODEL")?;
        let timeout = timeout.duration();
        let (client, key) = transport;
        let endpoint = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{model}:streamGenerateContent?alt=sse"
        );
        Ok(Self {
            client,
            timeout,
            backend: Backend::Developer(key),
            topic: topic::External::load(env, "gemini")?,
            thinking,
            endpoint,
            model,
            totals: metrics::Totals::default(),
            hint_totals: metrics::Totals::default(),
            reviews: review::Totals::default(),
        })
    }

    pub(crate) fn transport(&self) -> std::borrow::Cow<'static, str> {
        let google = match self.backend {
            Backend::Developer { .. } => "Gemini Decisions API / Gemini API",
            Backend::Vertex(_) => "Gemini Decisions API / Vertex AI",
        };
        match &self.topic {
            None => google.into(),
            Some(topic) => format!("{google} / 주제: {} ({})", topic.name(), topic.model).into(),
        }
    }

    pub fn from_env(env: &Env) -> Result<Self, Error> {
        Self::authenticated(env, Timeout::load(env).ok_or(Error::Config)?)
    }

    fn authenticated(env: &Env, timeout: Timeout) -> Result<Self, Error> {
        let file = env
            .require("GOOGLE_APPLICATION_CREDENTIALS")
            .map_err(|_| Error::Auth)?;
        let credentials = auth::credentials(std::path::Path::new(file))?;
        Self::configured(env, credentials, timeout)
    }

    pub fn new(env: &Env, credentials: Credentials) -> Result<Self, Error> {
        Self::configured(env, credentials, Timeout::load(env).ok_or(Error::Config)?)
    }

    fn configured(env: &Env, credentials: Credentials, timeout: Timeout) -> Result<Self, Error> {
        let thinking = ThinkingLevel::from_env(env)?;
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
        let timeout = timeout.duration();
        let client = reqwest::Client::builder()
            .https_only(true)
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .build()?;
        let base = llm::gemini::endpoint::vertex_base_url("global");
        let endpoint = format!(
            "{base}v1/projects/{project}/locations/global/publishers/google/models/{model}:streamGenerateContent?alt=sse"
        );
        Ok(Self {
            client,
            timeout,
            backend: Backend::Vertex(credentials),
            topic: topic::External::load(env, "vertex")?,
            thinking,
            endpoint,
            model,
            totals: metrics::Totals::default(),
            hint_totals: metrics::Totals::default(),
            reviews: review::Totals::default(),
        })
    }

    pub(crate) fn write_metrics(&self, text: &mut String) -> std::fmt::Result {
        let provider = match self.backend {
            Backend::Developer { .. } => "gemini",
            Backend::Vertex(_) => "vertex",
        };
        self.totals.render(text, provider)?;
        if let Some(topic) = &self.topic {
            topic.totals.render(text, topic.name())?;
        }
        self.hint_totals
            .render_prefixed(text, "twentyq_hint_generation")?;
        self.reviews.render(text)
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    fn request(system: &str, input: &str, schema: &Value, thinking: ThinkingLevel) -> Value {
        json!({
            "systemInstruction": {"parts": [{"text": system}]},
            "contents": [{"role": "user", "parts": [{"text": input}]}],
            "generationConfig": {
                "responseMimeType": "application/json",
                "responseJsonSchema": schema,
                "thinkingConfig": {"thinkingLevel": thinking.as_str(), "includeThoughts": false}
            }
        })
    }

    async fn output(
        &self,
        system: &str,
        request: Value,
        timeout: Duration,
    ) -> Result<Value, Error> {
        self.output_with(system, request, timeout, None).await
    }

    async fn output_with(
        &self,
        system: &str,
        request: Value,
        timeout: Duration,
        extra: Option<&metrics::Totals>,
    ) -> Result<Value, Error> {
        let raw = tokio::time::timeout(timeout, self.send_with(request, extra))
            .await
            .map_err(|_| Error::Timeout)??;
        parse_output(&raw, system)
    }

    async fn send_with(
        &self,
        request: Value,
        extra: Option<&metrics::Totals>,
    ) -> Result<String, Error> {
        let request_builder = self
            .backend
            .authorize(self.client.post(&self.endpoint))
            .await?;
        self.totals.start();
        if let Some(totals) = extra {
            totals.start();
        }
        let mut response = request_builder
            .header(CONTENT_TYPE, "application/json")
            .body(request.to_string())
            .send()
            .await?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(Error::Http(response.status()));
        }
        if !has_media_type(&response, "text/event-stream") {
            return Err(Error::InvalidStream);
        }
        let mut stream = std::mem::DropGuard::new(stream::Stream::default(), |stream| {
            self.totals.record(stream.usage);
            if let Some(totals) = extra {
                totals.record(stream.usage);
            }
        });
        while let Some(chunk) = response.chunk().await? {
            stream.feed(&chunk)?;
        }
        stream.finish()
    }

    pub(crate) async fn hint_questions(&self, round: &Round) -> Result<HintPlan, Error> {
        let history = round.recent();
        let stage = hint_stage(&history, &round.wrong.recent);
        let narrowed = stage.is_narrowed();
        let count = if narrowed {
            NARROWED_HINTS
        } else {
            UNNARROWED_HINTS
        };
        let schema = json!({
            "type":"object","additionalProperties":false,"required":["questions"],
            "properties":{"questions":{"type":"array","items":{"type":"string"},"minItems":count,"maxItems":count}}
        });
        let input = json!({
            "category": round.topic.category, "subcategory": round.topic.subcategory(),
            "history": history, "wrong_guesses": round.wrong.recent
        });
        let stage_rule = match stage {
            HintStage::Unnarrowed => Some(PROMPTS.unnarrowed_hint_rule.as_str()),
            HintStage::Stalled => Some(PROMPTS.stalled_hint_rule.as_str()),
            HintStage::Narrowed => None,
            HintStage::Exhausted => Some(PROMPTS.final_hint_rule.as_str()),
        };
        let system = instructions(&PROMPTS.next_question, stage_rule);
        let thinking = if narrowed {
            self.thinking.max(ThinkingLevel::Medium)
        } else {
            self.thinking
        };
        let request = Self::request(&system, &input.to_string(), &schema, thinking);
        let limit = self.timeout.min(crate::model::HINT_QUESTION_TIMEOUT);
        let value = self
            .output_with(&system, request, limit, Some(&self.hint_totals))
            .await?;
        let questions = candidates_from(value, round, &history, count)?;
        Ok(HintPlan { questions, stage })
    }

    pub(crate) const fn external_topics(&self) -> bool {
        self.topic.is_some()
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
            .filter(|c| *c == Category::Movie && !request.allows(*c))
            .collect::<Vec<_>>();
        let system = instructions(&PROMPTS.select_topic, None);
        let deadline = tokio::time::Instant::now() + self.timeout;
        let attempts = if self.external_topics() { 1 } else { 4 };
        for _ in 0..attempts {
            let input = json!({
                "requested_category": category,
                "excluded_categories": excluded,
                "banned_topics": banned,
            })
            .to_string();
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
            let value = tokio::time::timeout_at(deadline, async {
                let schema = topic_schema(request, self.external_topics());
                if let Some(topic) = &self.topic {
                    topic.generate(&self.client, &system, &input, schema).await
                } else {
                    let body = Self::request(&system, &input, &schema, self.thinking);
                    self.output(&system, body, self.timeout).await
                }
            })
            .await
            .map_err(|_| Error::Timeout)??;
            let topic = topic_from(value)?;
            if !request.allows(topic.category) {
                banned.push(topic.name);
                continue;
            }
            match topics::resolve_generated(topic, &banned) {
                Ok(selected) => return Ok(selected),
                Err(name) => banned.push(name),
            }
        }
        Err(Error::Exhausted)
    }
}

fn has_media_type(response: &reqwest::Response, expected: &str) -> bool {
    response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case(expected))
}

fn parse_output(raw: &str, system: &str) -> Result<Value, Error> {
    let value = jsonv::from_str::<Value>(raw).map_err(|_| Error::InvalidOutput)?;
    if !safe_output(&value, system) {
        return Err(Error::InvalidOutput);
    }
    Ok(value)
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

fn positive_score(history: &[Exchange<'_>]) -> usize {
    history
        .iter()
        .map(|item| match item.answer {
            Scale::Yes => 2,
            Scale::UsuallyYes => 1,
            Scale::UsuallyNo | Scale::No => 0,
        })
        .sum()
}

fn is_narrowed(history: &[Exchange<'_>], wrong_guesses: &[String]) -> bool {
    if !wrong_guesses.is_empty() || history.len() >= 22 {
        return true;
    }
    let score = positive_score(history);
    score >= 8 || (history.len() >= 7 && score >= 5)
}

fn is_stalled(history: &[Exchange<'_>]) -> bool {
    let trailing_negatives = history.len() >= 4
        && history[history.len() - 4..]
            .iter()
            .all(|item| matches!(item.answer, Scale::No | Scale::UsuallyNo));
    trailing_negatives || (history.len() >= 6 && positive_score(history) <= 2)
}

pub(crate) fn hint_stage(history: &[Exchange<'_>], wrong_guesses: &[String]) -> HintStage {
    if history.len() == crate::game::round::MAX_QUESTIONS {
        HintStage::Exhausted
    } else if is_narrowed(history, wrong_guesses) {
        HintStage::Narrowed
    } else if is_stalled(history) {
        HintStage::Stalled
    } else {
        HintStage::Unnarrowed
    }
}

fn candidates_from(
    value: Value,
    round: &Round,
    history: &[Exchange<'_>],
    limit: usize,
) -> Result<Vec<String>, Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Next {
        questions: Vec<String>,
    }
    let Next { questions } =
        serde_json::from_value::<Next>(value).map_err(|_| Error::InvalidOutput)?;
    if questions.len() > UNNARROWED_HINTS {
        return Err(Error::InvalidOutput);
    }
    let mut seen = Vec::new();
    let mut selected = Vec::with_capacity(questions.len().min(limit));
    for raw in &questions {
        let Ok(candidate) = question_from(raw, round, history) else {
            continue;
        };
        let key = equality_key(&candidate);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        selected.push(candidate);
        if selected.len() == limit {
            break;
        }
    }
    if selected.is_empty() {
        return Err(Error::InvalidOutput);
    }
    Ok(selected)
}

pub(crate) fn question_from(
    question: &str,
    round: &Round,
    history: &[Exchange<'_>],
) -> Result<String, Error> {
    let parsed = Question::raw(question);
    let text = match parsed {
        Question::Property(_) => parsed.checked_body(|_| false, None),
        Question::Guess(_) => None,
    }
    .ok_or(Error::InvalidOutput)?;
    let asked = equality_key(text);
    let topic = &round.topic;
    if text.chars().nth(MAX_HINT_CHARS).is_some()
        || crate::guard::blocks(text)
        || !text.chars().any(|ch| ('가'..='힣').contains(&ch))
        || text.contains("://")
        || quotes_or_lists(text)
        || topic.repeats_category(&asked)
        || history
            .iter()
            .any(|item| equality_key(item.question) == asked)
    {
        return Err(Error::InvalidOutput);
    }
    let key = crate::guard::compact(text);
    let restricted =
        topics::answer_names(topic).chain(round.wrong.recent.iter().map(String::as_str));
    if restricted
        .map(crate::guard::compact)
        .any(|s| hint_mentions(text, &key, &s))
    {
        return Err(Error::InvalidOutput);
    }
    Ok(text.to_owned())
}

fn is_counter_determiner(word: &str) -> bool {
    matches!(
        word,
        "한" | "두"
            | "세"
            | "네"
            | "다섯"
            | "여섯"
            | "일곱"
            | "여덟"
            | "아홉"
            | "열"
            | "여러"
            | "몇"
            | "수십"
            | "수백"
    ) || word.chars().last().is_some_and(|c| c.is_ascii_digit())
}

fn is_single_char_false_positive(
    answer: &str,
    suffix: &str,
    prev: Option<&str>,
    next: Option<&str>,
) -> bool {
    if answer == "개" && prev.is_some_and(is_counter_determiner) {
        return true;
    }
    answer == "말"
        && matches!(suffix, "로" | "로만")
        && next.is_some_and(|following| {
            [
                "표현",
                "설명",
                "전달",
                "전하",
                "이루",
                "다할",
                "다하",
                "소통",
                "주고받",
                "풀어",
            ]
            .into_iter()
            .any(|stem| following.starts_with(stem))
        })
}

const NOUN_SUFFIXES: &[&str] = &[
    "",
    "은",
    "는",
    "이",
    "가",
    "을",
    "를",
    "의",
    "도",
    "로",
    "으로",
    "로만",
    "으로만",
    "에",
    "에서",
    "에게",
    "한테",
    "까지",
    "부터",
    "마다",
    "밖에",
    "보다",
    "만",
    "나",
    "이나",
    "야",
    "이야",
    "예요",
    "이에요",
    "인가",
    "인가요",
    "입니까",
    "인지",
    "이고",
    "고",
    "이죠",
    "죠",
    "이며",
    "며",
    "이라",
    "라",
    "이라서",
    "라서",
    "이라면",
    "라면",
    "이니까",
    "니까",
    "이랑",
    "랑",
    "하고",
    "에는",
    "에도",
    "에만",
    "에서는",
    "에서도",
    "로는",
    "로도",
    "으로는",
    "으로도",
    "입니다",
    "이다",
    "처럼",
    "와",
    "과",
];

fn mentions_name_part(question: &str, topic: &Topic) -> bool {
    question
        .split(|c: char| !('가'..='힣').contains(&c))
        .any(|word| {
            word.char_indices().skip(1).any(|(i, c)| {
                let (stem, suffix) = word.split_at(i + c.len_utf8());
                NOUN_SUFFIXES.contains(&suffix)
                    && topics::answer_names(topic).any(|name| name.contains(stem))
            })
        })
}

impl Topic {
    pub(crate) fn is_direct_hint(&self, question: &str) -> bool {
        let markers: &[&str] = match self.category {
            Category::Concept => &["가리키", "의미하", "뜻하", "뜻인", "일컫", "지칭"],
            Category::IdiomProverb => &[
                "등장",
                "나오",
                "나와",
                "장면",
                "소재",
                "단어",
                "글자",
                "들어가",
            ],
            _ => &[],
        };
        crate::guard::contains_any(question, markers) || mentions_name_part(question, self)
    }
}

fn single_char_match(words: &[&str], index: usize, answer: &str) -> bool {
    let compact = crate::guard::compact(words[index]);
    let Some(suffix) = compact.strip_prefix(answer) else {
        return false;
    };
    NOUN_SUFFIXES.contains(&suffix)
        && !is_single_char_false_positive(
            answer,
            suffix,
            index.checked_sub(1).and_then(|i| words.get(i).copied()),
            words.get(index + 1).copied(),
        )
}

fn quotes_or_lists(text: &str) -> bool {
    text.contains(['"', '\'', '“', '”', '‘', '’', '「', '」', '『', '』'])
        || (text.contains(',')
            && text
                .split(|c: char| !c.is_alphanumeric())
                .filter_map(|word| word.strip_prefix('등'))
                .any(|suffix| NOUN_SUFFIXES.contains(&suffix)))
}

fn hint_mentions(text: &str, key: &str, answer: &str) -> bool {
    if answer.is_empty() {
        return false;
    }
    if answer.chars().count() == 1 {
        let words: Vec<&str> = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        return (0..words.len()).any(|index| single_char_match(&words, index, answer));
    }
    if key.contains(answer) {
        return true;
    }
    if !answer.chars().all(|c| ('가'..='힣').contains(&c)) {
        return false;
    }
    let initials: String = answer
        .chars()
        .filter_map(|c| {
            let n = (u32::from(c) - u32::from('가')) / (21 * 28);
            "ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ"
                .chars()
                .nth(usize::try_from(n).ok()?)
        })
        .collect();
    key.contains(&crate::guard::compact(&initials))
}

fn topic_schema(request: TopicRequest, strict: bool) -> Value {
    let mut required = vec!["summary", "attributes", "aliases"];
    let place = matches!(request, TopicRequest::Specific(Category::Place));
    if strict || place {
        required.push("place_kind");
    }
    let kind = json!({"type":"string","enum":[PlaceKind::Generic, PlaceKind::Specific]});
    let kind = if strict && !place {
        json!({"anyOf":[kind, {"type":"null"}]})
    } else {
        kind
    };
    let list = |max| json!({"type":"array","items":{"type":"string"},"maxItems":max});
    json!({
        "type":"object","additionalProperties":false,"required":["name","category","details"],
        "properties":{
            "name":{"type":"string"}, "category":{"type":"string","enum":Category::ALL},
            "details":{"type":"object","additionalProperties":false,"required":required,
                "properties":{"summary":{"type":"string"},"attributes":list(6),"aliases":list(4),
                    "place_kind":kind}}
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
        #[serde(skip_serializing_if = "Option::is_none")]
        place_kind: Option<PlaceKind>,
    }
    if !value["category"].is_string()
        || !matches!(
            value["details"].get("place_kind"),
            None | Some(Value::String(_) | Value::Null)
        )
    {
        return Err(Error::InvalidOutput);
    }
    let generated: Generated = serde_json::from_value(value).map_err(|_| Error::InvalidOutput)?;
    let details = generated.details;
    if (generated.category == Category::Place) != details.place_kind.is_some()
        || details.attributes.len() > 6
        || details.aliases.len() > 4
    {
        return Err(Error::InvalidOutput);
    }
    let Value::Object(details) = serde_json::to_value(details).map_err(|_| Error::InvalidOutput)?
    else {
        return Err(Error::InvalidOutput);
    };
    Ok(Topic {
        name: generated.name,
        category: generated.category,
        details,
    })
}
