use std::collections::BTreeMap;
use std::time::Duration;

use envutil::Env;

use crate::category::Category;
use crate::game::Topic;

pub const DECISION_MODEL: &str = "gemini-decision-2";
pub const MIN_TIMEOUT: Duration = Duration::from_secs(60);
pub const DECISION_TIMEOUT: Duration = Duration::from_secs(15);
pub const REVIEW_TIMEOUT: Duration = Duration::from_secs(15);
pub const HINT_QUESTION_TIMEOUT: Duration = Duration::from_secs(30);

pub fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

pub fn valid_model_name(model: &str) -> bool {
    valid_component(model) && model.starts_with("gemini-") && !model.starts_with("gemini-decision-")
}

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

pub struct PropertyPrompt {
    pub common: &'static str,
    place: std::sync::OnceLock<String>,
    relation: std::sync::OnceLock<String>,
}

impl PropertyPrompt {
    pub const fn new(common: &'static str) -> Self {
        Self {
            common,
            place: std::sync::OnceLock::new(),
            relation: std::sync::OnceLock::new(),
        }
    }

    pub fn for_category(&'static self, category: Category) -> &'static str {
        let (prompt, rules) = match category {
            Category::Place => (&self.place, include_str!("game/place_rules.txt")),
            Category::Concept | Category::IdiomProverb => {
                (&self.relation, include_str!("game/relation_rules.txt"))
            }
            _ => return self.common,
        };
        prompt.get_or_init(|| [self.common, rules].concat())
    }
}

impl Topic {
    pub(crate) fn model_details(&self) -> BTreeMap<&'static str, &serde_json::Value> {
        [
            "subcategory",
            "summary",
            "scope",
            "answer_scope",
            "attributes",
            "aliases",
            "note",
        ]
        .into_iter()
        .filter_map(|key| {
            let value = self.details.get(key)?;
            let allowed = match key {
                "subcategory" => self.subcategory().is_some(),
                "aliases" | "attributes" => value
                    .as_array()
                    .is_some_and(|items| items.iter().all(serde_json::Value::is_string)),
                _ => value.is_string(),
            };
            allowed.then_some((key, value))
        })
        .collect()
    }
}
