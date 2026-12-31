pub mod stream;
pub mod wire;

#[cfg(test)]
mod tests;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use self::wire::{
    Checked, CheckedList, CheckedText, Coded, CompletedResponse, Incomplete, Text,
    deserialize_checked_list, deserialize_checked_text,
};
use crate::de::Object;
use crate::{ErrorKind, Usage};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid Responses request")]
    InvalidRequest,
    #[error("invalid Responses envelope")]
    InvalidResponse,
    #[error("no visible output in completed response")]
    EmptyText,
    #[error("response did not complete")]
    Incomplete,
    #[error("request refused")]
    Refused,
    #[error("output token limit reached")]
    Limit,
    #[error("Responses API returned an error")]
    Provider { code: Option<String> },
}

impl Error {
    pub const fn kind(&self) -> ErrorKind {
        match self {
            Self::InvalidRequest => ErrorKind::InvalidRequest,
            Self::InvalidResponse | Self::EmptyText => ErrorKind::InvalidResponse,
            Self::Incomplete => ErrorKind::Incomplete,
            Self::Refused => ErrorKind::Refused,
            Self::Limit => ErrorKind::Limit,
            Self::Provider { .. } => ErrorKind::Provider,
        }
    }
}

pub fn request_body(model: &str, input: Value) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("input".into(), input);
    body
}

pub fn text_format(name: &str, schema: Map<String, Value>, strict: bool) -> Value {
    let mut format = Map::new();
    format.insert("type".into(), json!("json_schema"));
    format.insert("name".into(), json!(name));
    format.insert("schema".into(), Value::Object(schema));
    format.insert("strict".into(), Value::Bool(strict));
    let mut text = Map::new();
    text.insert("format".into(), Value::Object(format));
    Value::Object(text)
}

pub fn structured_request(
    model: &str,
    system: &str,
    input: &str,
    schema: Value,
    max_output_tokens: u32,
) -> Result<Value, Error> {
    let Value::Object(schema) = schema else {
        return Err(Error::InvalidRequest);
    };
    if schema.is_empty()
        || model.trim().is_empty()
        || input.trim().is_empty()
        || max_output_tokens == 0
    {
        return Err(Error::InvalidRequest);
    }
    let mut body = request_body(model, json!(input));
    body.insert("instructions".into(), json!(system));
    body.insert("store".into(), Value::Bool(false));
    body.insert("max_output_tokens".into(), json!(max_output_tokens));
    body.insert("text".into(), text_format("result", schema, true));
    Ok(Value::Object(body))
}

pub fn parse<'a, T: Deserialize<'a>>(payload: &'a [u8]) -> Option<T> {
    jsonv::from_bytes::<Object<T>>(payload)
        .ok()
        .map(|object| object.0)
}

#[derive(Deserialize)]
struct FailureEnvelope {
    #[serde(default, deserialize_with = "deserialize_checked_text")]
    code: CheckedText,
    #[serde(default)]
    error: Checked<Coded>,
    #[serde(default)]
    response: Checked<FailureResponse>,
}

#[derive(Default, Deserialize)]
struct FailureResponse {
    #[serde(default)]
    error: Checked<Coded>,
    #[serde(default)]
    incomplete_details: Checked<Incomplete>,
}

pub fn failure_code(payload: &[u8]) -> Option<String> {
    let envelope = parse::<FailureEnvelope>(payload)?;
    let response = envelope.response.into_option().unwrap_or_default();
    [
        envelope.code.into_option(),
        envelope
            .error
            .into_option()
            .and_then(|error| error.code.into_option()),
        response
            .error
            .into_option()
            .and_then(|error| error.code.into_option()),
        response
            .incomplete_details
            .into_option()
            .and_then(|details| details.reason.into_option()),
    ]
    .into_iter()
    .flatten()
    .find_map(|code| {
        let trimmed = sanitized_code(&code)?;
        Some(if trimmed.len() == code.len() {
            code
        } else {
            trimmed.to_owned()
        })
    })
}

fn sanitized_code(code: &str) -> Option<&str> {
    let code = code.trim();
    (!code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')))
    .then_some(code)
}

type StructuredResponse = CompletedResponse<StructuredItem, StructuredUsage>;

#[derive(Deserialize)]
struct StructuredUsage {
    #[serde(default, deserialize_with = "counter")]
    input_tokens: Option<i64>,
    #[serde(default, deserialize_with = "counter")]
    output_tokens: Option<i64>,
    #[serde(default, deserialize_with = "counter")]
    total_tokens: Option<i64>,
    input_tokens_details: Option<Object<InputDetails>>,
    output_tokens_details: Option<Object<OutputDetails>>,
}

#[derive(Deserialize)]
struct InputDetails {
    #[serde(default, deserialize_with = "counter")]
    cached_tokens: Option<i64>,
    #[serde(default, deserialize_with = "counter")]
    cache_write_tokens: Option<i64>,
}

#[derive(Deserialize)]
struct OutputDetails {
    #[serde(default, deserialize_with = "counter")]
    reasoning_tokens: Option<i64>,
}

fn counter<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    let value = i64::deserialize(deserializer)?;
    if value < 0 {
        return Err(serde::de::Error::custom("negative token count"));
    }
    Ok(Some(value))
}

impl From<&StructuredUsage> for Usage {
    fn from(usage: &StructuredUsage) -> Self {
        let input = usage.input_tokens_details.as_ref();
        Self {
            input: usage.input_tokens,
            output: usage.output_tokens,
            total: usage.total_tokens,
            cached_input: input.and_then(|details| details.0.cached_tokens),
            cache_write: input.and_then(|details| details.0.cache_write_tokens),
            reasoning_output: usage
                .output_tokens_details
                .as_ref()
                .and_then(|details| details.0.reasoning_tokens),
            tool_use_input: None,
        }
    }
}

#[derive(Deserialize)]
struct StructuredItem {
    #[serde(
        rename = "type",
        default,
        deserialize_with = "deserialize_checked_text"
    )]
    kind: CheckedText,
    #[serde(default, deserialize_with = "deserialize_checked_text")]
    status: CheckedText,
    #[serde(default, deserialize_with = "deserialize_checked_text")]
    role: CheckedText,
    #[serde(default, deserialize_with = "deserialize_checked_text")]
    phase: CheckedText,
    #[serde(default, deserialize_with = "deserialize_checked_list")]
    content: CheckedList<Checked<Part>>,
}

impl StructuredItem {
    fn message_text(self, selected: bool) -> Result<String, Error> {
        let content = self
            .content
            .into_option()
            .filter(|parts| !parts.is_empty())
            .ok_or(Error::InvalidResponse)?;
        let mut text = String::new();
        for part in content {
            let part = part.into_option().ok_or(Error::InvalidResponse)?;
            if part.kind.as_str() != Some("output_text") {
                return Err(Error::InvalidResponse);
            }
            let segment = part.text.into_option().ok_or(Error::InvalidResponse)?;
            if !selected {
                continue;
            }
            if text.is_empty() {
                text = segment;
            } else {
                text.push_str(&segment);
            }
        }
        Ok(text)
    }

    fn refused(&self) -> bool {
        self.kind.as_str() == Some("refusal")
            || self.kind.as_str() == Some("message")
                && self.content.as_ref().is_some_and(|parts| {
                    parts
                        .iter()
                        .filter_map(Checked::as_ref)
                        .any(|part| part.kind.as_str() == Some("refusal"))
                })
    }
}

#[derive(Deserialize)]
struct Part {
    #[serde(
        rename = "type",
        default,
        deserialize_with = "deserialize_checked_text"
    )]
    kind: CheckedText,
    #[serde(default, deserialize_with = "deserialize_checked_text")]
    text: CheckedText,
}

fn rejection(code: Option<&str>) -> Option<Error> {
    match code {
        Some(
            "moderation_blocked"
            | "content_filter"
            | "content_policy_violation"
            | "image_content_policy_violation",
        ) => Some(Error::Refused),
        Some("max_output_tokens") => Some(Error::Limit),
        _ => None,
    }
}

fn terminal(response: &StructuredResponse) -> Result<(), Error> {
    if response.error.is_invalid() || response.incomplete_details.is_invalid() {
        return Err(Error::InvalidResponse);
    }
    if let Some(error) = response.error.as_ref() {
        let code = error.code.as_str().and_then(sanitized_code);
        return Err(rejection(code).unwrap_or_else(|| Error::Provider {
            code: code.map(str::to_owned),
        }));
    }
    if let Some(details) = response.incomplete_details.as_ref() {
        return Err(rejection(details.reason.as_str()).unwrap_or(Error::Incomplete));
    }
    match response.status.as_ref().map(Text::as_str) {
        Some("completed") if !response.has_invalid_shape() => Ok(()),
        Some("failed") => Err(Error::Provider { code: None }),
        Some("refused" | "blocked") => Err(Error::Refused),
        Some("incomplete" | "in_progress" | "queued" | "cancelled") => Err(Error::Incomplete),
        _ => Err(Error::InvalidResponse),
    }
}

pub fn structured_response(raw: &[u8]) -> Result<(String, Usage), Error> {
    let mut usage = Usage::default();
    let text = structured_response_with_usage(raw, |reported| usage = reported)?;
    Ok((text, usage))
}

pub fn structured_response_with_usage(
    raw: &[u8],
    observe: impl FnOnce(Usage),
) -> Result<String, Error> {
    let response = parse::<StructuredResponse>(raw).ok_or(Error::InvalidResponse)?;
    if let Some(usage) = response.usage.as_ref().map(Usage::from)
        && usage != Usage::default()
    {
        observe(usage);
    }
    terminal(&response)?;
    let output = response
        .output
        .into_option()
        .ok_or(Error::InvalidResponse)?;
    let text = final_message(output)?;
    if text.trim().is_empty() {
        return Err(Error::EmptyText);
    }
    Ok(text)
}

fn final_message(output: Vec<Checked<StructuredItem>>) -> Result<String, Error> {
    let mut explicit = false;
    for item in output.iter().filter_map(Checked::as_ref) {
        if item.refused() {
            return Err(Error::Refused);
        }
        explicit |=
            item.kind.as_str() == Some("message") && item.phase.as_str() == Some("final_answer");
    }

    let mut answer = None;
    for item in output {
        let item = item.into_option().ok_or(Error::InvalidResponse)?;
        if item.status.is_invalid() {
            return Err(Error::InvalidResponse);
        }
        match item.status.as_str() {
            None | Some("completed") => {}
            Some("in_progress" | "incomplete") => return Err(Error::Incomplete),
            _ => return Err(Error::InvalidResponse),
        }
        match item.kind.as_str() {
            Some("reasoning") => continue,
            Some("message") if item.role.is_absent() || item.role.as_str() == Some("assistant") => {
            }
            _ => return Err(Error::InvalidResponse),
        }
        let selected = match &item.phase {
            Checked::Absent => !explicit,
            Checked::Valid(phase) if phase == "commentary" => false,
            Checked::Valid(phase) if phase == "final_answer" => true,
            Checked::Invalid | Checked::Valid(_) => return Err(Error::InvalidResponse),
        };
        if selected && answer.is_some() {
            return Err(Error::InvalidResponse);
        }
        let text = item.message_text(selected)?;
        if selected {
            answer = Some(text);
        }
    }
    answer.ok_or(Error::EmptyText)
}
