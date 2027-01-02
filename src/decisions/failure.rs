use serde::{Deserialize, Serialize};

use super::{Decisions, error::Error, response::PropertyTrace, thresholds::Thresholds};
use crate::model::DECISION_MODEL as MODEL;
use crate::vertex;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    Timeout,
    Transport,
    Http(u16),
    TooLarge,
    InvalidResponse,
    InvalidStream,
    InvalidOutput,
    Authentication,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case", deny_unknown_fields)]
pub enum FailedJudgment {
    Primary {
        cause: Cause,
        model: String,
        scope_min: f64,
        answer_min: f64,
    },
    Review {
        cause: Cause,
        trace: PropertyTrace,
    },
}

impl Decisions {
    pub(crate) fn failed_primary(&self, error: &Error) -> Option<FailedJudgment> {
        let cause = match error {
            Error::Timeout => Cause::Timeout,
            Error::Transport => Cause::Transport,
            Error::Http(status) => Cause::Http(status.as_u16()),
            Error::TooLarge => Cause::TooLarge,
            Error::InvalidResponse => Cause::InvalidResponse,
            Error::Blocked
            | Error::InvalidInput
            | Error::Config(_)
            | Error::ApiKey
            | Error::Threshold
            | Error::Consensus
            | Error::InvalidTimeout => return None,
        };
        Some(FailedJudgment::Primary {
            cause,
            model: MODEL.to_owned(),
            scope_min: self.thresholds.scope,
            answer_min: self.thresholds.answer,
        })
    }
}

impl FailedJudgment {
    pub(crate) fn review(error: &vertex::Error, trace: PropertyTrace) -> Option<Self> {
        let cause = match error {
            vertex::Error::Timeout => Cause::Timeout,
            vertex::Error::Transport => Cause::Transport,
            vertex::Error::Http(status) => Cause::Http(status.as_u16()),
            vertex::Error::TooLarge => Cause::TooLarge,
            vertex::Error::InvalidStream | vertex::Error::Truncated => Cause::InvalidStream,
            vertex::Error::InvalidOutput => Cause::InvalidOutput,
            vertex::Error::Auth | vertex::Error::Credentials(_) => Cause::Authentication,
            vertex::Error::Blocked | vertex::Error::Config | vertex::Error::Exhausted => {
                return None;
            }
        };
        Some(Self::Review { cause, trace })
    }

    pub(crate) fn valid(&self) -> bool {
        let cause = match self {
            Self::Primary {
                cause,
                model,
                scope_min,
                answer_min,
            } => {
                if model != MODEL
                    || Thresholds::new(*scope_min, *answer_min, 1.0, 1.0).is_err()
                    || matches!(
                        cause,
                        Cause::InvalidStream | Cause::InvalidOutput | Cause::Authentication
                    )
                {
                    return false;
                }
                cause
            }
            Self::Review { cause, trace } => {
                if trace.validate(None).is_err() || matches!(cause, Cause::InvalidResponse) {
                    return false;
                }
                cause
            }
        };
        !matches!(cause, Cause::Http(code) if *code == 200 || http::StatusCode::from_u16(*code).is_err())
    }
}
