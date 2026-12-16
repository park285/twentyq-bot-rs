use std::collections::BTreeMap;
use std::time::Duration;

use envutil::Env;

use crate::game::Topic;

pub const DECISION_MODEL: &str = "gemini-decision-2";
pub const MIN_TIMEOUT: Duration = Duration::from_secs(60);
pub const DECISION_TIMEOUT: Duration = Duration::from_secs(15);
pub const REVIEW_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Clone, Copy)]
pub struct Timeout(Duration);

impl Timeout {
    pub const DEFAULT: Self = Self(MIN_TIMEOUT);

    pub fn load(env: &Env) -> Option<Self> {
        let seconds = env
            .parse_or("LLM_TIMEOUT_SECONDS", Self::DEFAULT.0.as_secs())
            .ok()?;
        let timeout = Duration::from_secs(seconds);
        (timeout >= MIN_TIMEOUT && timeout.as_nanos() <= u128::from(i64::MAX.unsigned_abs()))
            .then_some(Self(timeout))
    }

    pub const fn duration(self) -> Duration {
        self.0
    }
}

impl Topic {
    pub(crate) fn model_details(&self, hint: bool) -> BTreeMap<&'static str, &serde_json::Value> {
        [
            "summary",
            "scope",
            "answer_scope",
            "attributes",
            "aliases",
            "avoid_hints",
            "note",
        ]
        .into_iter()
        .filter_map(|key| {
            if !hint && key == "avoid_hints" {
                return None;
            }
            let value = self.details.get(key)?;
            let allowed = match key {
                "aliases" | "attributes" | "avoid_hints" => value
                    .as_array()
                    .is_some_and(|items| items.iter().all(serde_json::Value::is_string)),
                _ => value.is_string(),
            };
            allowed.then_some((key, value))
        })
        .collect()
    }
}
