use serde_json::Value;

#[cfg(test)]
mod tests;

const SAFETY_CODES: [&str; 5] = [
    "safety",
    "prohibited_content",
    "blocklist",
    "image_safety",
    "content_blocked",
];
const CONFIGURATION_STATUSES: [&str; 1] = ["FAILED_PRECONDITION"];
const CONFIGURATION_REASONS: [&str; 1] = ["API_KEY_INVALID"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BadRequest {
    pub safety_code: Option<&'static str>,
    pub status: Option<&'static str>,
    pub reason: Option<&'static str>,
}

impl BadRequest {
    pub fn from_body(raw: &[u8]) -> Self {
        let body = serde_json::from_slice::<Value>(raw).unwrap_or_default();
        let error = &body["error"];
        Self {
            safety_code: known(&error["code"], &SAFETY_CODES),
            status: known(&error["status"], &CONFIGURATION_STATUSES),
            reason: error["details"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|detail| known(&detail["reason"], &CONFIGURATION_REASONS)),
        }
    }
}

fn known(value: &Value, names: &[&'static str]) -> Option<&'static str> {
    let value = value.as_str()?;
    names.iter().copied().find(|name| *name == value)
}
