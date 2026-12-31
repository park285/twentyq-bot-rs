mod message;
mod schema;
#[cfg(test)]
mod tests;

use serde_json::{Map, Value, json};

use crate::ErrorKind;

pub const API_VERSION: &str = "2026-10-21";

pub use message::{AccumulateError, Block, Message, Usage, decode_event, lenient_integer, text_of};
pub use schema::{SchemaError, output_config, output_schema, type_unions_to_any_of};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid Claude Messages request")]
    InvalidRequest,
    #[error("invalid Claude Messages response")]
    InvalidResponse,
    #[error("Claude returned no visible text")]
    EmptyText,
    #[error("Claude did not finish the message")]
    Incomplete,
    #[error("Claude declined the request")]
    Refused,
    #[error("Claude reached a token limit")]
    Limit,
    #[error("Claude returned a provider error")]
    Provider,
}

impl Error {
    pub const fn kind(&self) -> ErrorKind {
        match self {
            Self::InvalidRequest => ErrorKind::InvalidRequest,
            Self::InvalidResponse | Self::EmptyText => ErrorKind::InvalidResponse,
            Self::Incomplete => ErrorKind::Incomplete,
            Self::Refused => ErrorKind::Refused,
            Self::Limit => ErrorKind::Limit,
            Self::Provider => ErrorKind::Provider,
        }
    }
}

pub fn structured_request(
    model: &str,
    system: &str,
    input: &str,
    schema: Value,
    max_output_tokens: u32,
) -> Result<Value, Error> {
    if model.trim().is_empty() || input.trim().is_empty() || max_output_tokens == 0 {
        return Err(Error::InvalidRequest);
    }
    let Value::Object(schema) = schema else {
        return Err(Error::InvalidRequest);
    };
    let config = output_config("", Some(&schema)).map_err(|_| Error::InvalidRequest)?;
    let mut body = json!({
        "model": model,
        "system": system,
        "messages": [{"role": "user", "content": input}],
        "max_tokens": max_output_tokens,
        "stream": false,
    });
    body["output_config"] = Value::Object(config);
    Ok(body)
}

pub fn structured_response(raw: &[u8]) -> Result<(String, crate::Usage), Error> {
    let mut usage = crate::Usage::default();
    let text = structured_response_with_usage(raw, |reported| usage = reported)?;
    Ok((text, usage))
}

pub fn structured_response_with_usage(
    raw: &[u8],
    observe: impl FnOnce(crate::Usage),
) -> Result<String, Error> {
    let mut body: Map<String, Value> =
        jsonv::from_bytes(raw).map_err(|_| Error::InvalidResponse)?;
    let usage: Result<(), Error> = body.remove("usage").map_or(Ok(()), |value| {
        let counts = structured_usage(&value)?;
        if counts != crate::Usage::default() {
            observe(counts);
        }
        Ok(())
    });
    if text_of(&body, "type") == "error" || body.get("error").is_some_and(|v| !v.is_null()) {
        return Err(Error::Provider);
    }
    if body.get("type").is_some_and(|value| value != "message")
        || body.get("role").is_some_and(|value| value != "assistant")
    {
        return Err(Error::InvalidResponse);
    }
    match body.get("stop_reason") {
        Some(Value::String(reason)) if matches!(reason.as_str(), "blocked" | "content_filter") => {
            return Err(Error::Refused);
        }
        Some(Value::String(_)) => {}
        Some(Value::Null) => return Err(Error::Incomplete),
        _ => return Err(Error::InvalidResponse),
    }
    usage?;
    let message = message::decode_message(body);
    if message.content.iter().any(|block| block.kind == "refusal") {
        return Err(Error::Refused);
    }
    let text = message.visible_text();
    message.validate(&text)?;
    for block in &message.content {
        match block.kind.as_str() {
            "text" if block.raw.get("text").is_some_and(Value::is_string) => {}
            "thinking" | "redacted_thinking" => {}
            _ => return Err(Error::InvalidResponse),
        }
    }
    Ok(text)
}

fn structured_usage(usage: &Value) -> Result<crate::Usage, Error> {
    let fields = usage.as_object().ok_or(Error::InvalidResponse)?;
    let nullable = |key: &str| fields.get(key).filter(|value| !value.is_null());
    let input = token_count(fields.get("input_tokens"))?;
    let output = token_count(fields.get("output_tokens"))?;
    let thinking = match nullable("output_tokens_details") {
        Some(Value::Object(details)) => token_count(details.get("thinking_tokens"))?,
        Some(_) => return Err(Error::InvalidResponse),
        None => None,
    };
    let cached_input = token_count(nullable("cache_read_input_tokens"))?;
    let cache_write = token_count(nullable("cache_creation_input_tokens"))?;
    let total_input = input
        .unwrap_or_default()
        .checked_add(cached_input.unwrap_or_default())
        .and_then(|count| count.checked_add(cache_write.unwrap_or_default()))
        .ok_or(Error::InvalidResponse)?;
    Ok(crate::Usage {
        input: input.map(|_| total_input),
        output,
        cached_input,
        cache_write,
        reasoning_output: thinking,
        ..crate::Usage::default()
    })
}

fn token_count(value: Option<&Value>) -> Result<Option<i64>, Error> {
    value
        .map(|value| {
            value
                .as_i64()
                .filter(|&count| count >= 0)
                .ok_or(Error::InvalidResponse)
        })
        .transpose()
}
