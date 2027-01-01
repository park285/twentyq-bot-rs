use reqwest::header::CONTENT_TYPE;
use serde_json::Value;

use super::error::Error;

pub(super) fn has_media_type(response: &reqwest::Response, expected: &str) -> bool {
    response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case(expected))
}

pub(super) fn parse_output(raw: &str, system: &str) -> Result<Value, Error> {
    let value = jsonv::from_str::<Value>(raw).map_err(|_| Error::InvalidOutput)?;
    if !safe_output(&value, system) {
        return Err(Error::InvalidOutput);
    }
    Ok(value)
}

pub(super) fn safe_output(value: &Value, system: &str) -> bool {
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
