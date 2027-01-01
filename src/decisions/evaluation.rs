use serde::{Deserialize, Serialize};

use crate::game::judgment::Resolved;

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
