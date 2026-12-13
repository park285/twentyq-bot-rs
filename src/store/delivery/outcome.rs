use iris_client::{self as sdk, ReplyAcceptedResponse};
use std::time::Duration;

use super::{Attempt, Delivery, DeliveryPolicy};
use crate::store::outbox::request_id;
use crate::store::{Error, deadline};

pub(super) enum ResultKind {
    Accepted { receipt: String, more: bool },
    Retry(Option<Duration>),
    Reissue(String),
    Unknown(Option<Duration>),
    Stop,
    Conflict,
    Rejected,
    Review(&'static str),
}

impl Attempt {
    fn base(&self, cursor: u32) -> String {
        request_id(&self.message_id, &self.phase, self.ordinal, cursor)
    }

    pub(super) fn generation(&self) -> Option<u32> {
        let base = self.base(self.cursor);
        if base == self.request_id {
            return Some(0);
        }
        (1..=sdk::REPLY_REISSUE_MAX_GENERATIONS).find(|&n| {
            sdk::reissued_client_request_id(&base, n).is_ok_and(|id| id == self.request_id)
        })
    }

    pub(super) fn permit(
        &self,
        now: i64,
        policy: DeliveryPolicy,
    ) -> Result<Option<ResultKind>, Error> {
        if self.generation().is_none() {
            return Ok(Some(ResultKind::Review("unmatched_request_id")));
        }
        if self.uncertain && self.first.is_none() {
            return Ok(Some(ResultKind::Review("missing_attempt_time")));
        }
        if self.superseded {
            return Ok(Some(ResultKind::Stop));
        }
        if self.number > policy.max_attempts.get()
            || deadline(now, policy.timeout)? >= self.cutoff(policy)?
        {
            return Ok(Some(if self.uncertain {
                ResultKind::Review("automatic_replay_ended")
            } else {
                ResultKind::Stop
            }));
        }
        if deadline(now, policy.timeout)? >= self.until {
            return Err(Error::Fenced);
        }
        Ok(None)
    }

    fn cutoff(&self, policy: DeliveryPolicy) -> Result<i64, Error> {
        Ok(deadline(self.first.unwrap_or(self.began), policy.horizon)?.min(self.expires))
    }

    pub(super) fn classify(
        &self,
        sent: Result<ReplyAcceptedResponse, sdk::Error>,
        kind: &str,
        more: bool,
    ) -> ResultKind {
        match sent {
            Ok(receipt)
                if receipt.success
                    && receipt.delivery == "queued"
                    && !receipt.request_id.trim().is_empty()
                    && receipt.room == self.room
                    && receipt.kind == kind =>
            {
                ResultKind::Accepted {
                    receipt: receipt.request_id,
                    more,
                }
            }
            Ok(_) => ResultKind::Unknown(None),
            Err(error) => self.classify_error(&error),
        }
    }

    fn classify_error(&self, error: &sdk::Error) -> ResultKind {
        match error {
            error if error.is_not_sent() => ResultKind::Retry(None),
            error if error.is_pre_handoff_client_request_id_conflict() => self
                .generation()
                .and_then(|n| sdk::reissued_client_request_id(&self.base(self.cursor), n + 1).ok())
                .map_or(ResultKind::Stop, ResultKind::Reissue),
            error
                if error.client_request_id_conflict_code()
                    == Some(sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH) =>
            {
                ResultKind::Conflict
            }
            _ => classify_http(error),
        }
    }

    pub(super) fn finish(
        &self,
        mut result: ResultKind,
        policy: DeliveryPolicy,
        now: i64,
    ) -> Result<Settlement, Error> {
        if self.uncertain && matches!(result, ResultKind::Rejected) {
            result = ResultKind::Unknown(None);
        }
        let mut state = Settlement {
            outcome: Delivery::Unknown,
            request_id: self.request_id.clone(),
            available: now,
            receipt: None,
            reason: None,
            fallback: None,
        };
        match result {
            ResultKind::Accepted { receipt, more } => {
                if more {
                    state.request_id =
                        self.base(self.cursor.checked_add(1).ok_or(Error::InvalidData)?);
                    state.outcome = Delivery::Advanced;
                } else {
                    state.outcome = Delivery::Accepted;
                    state.receipt = Some(receipt);
                }
            }
            ResultKind::Stop => state.outcome = Delivery::Dead,
            ResultKind::Rejected => {
                state.outcome = Delivery::Dead;
                state.fallback = self.fallback_window(now, now, policy)?;
            }
            ResultKind::Conflict if self.uncertain => state.review("uncertain_payload_conflict"),
            ResultKind::Conflict => state.outcome = Delivery::Conflict,
            ResultKind::Review(reason) => state.review(reason),
            other => self.schedule(&other, &mut state, policy)?,
        }
        Ok(state)
    }

    fn fallback_window(
        &self,
        now: i64,
        available: i64,
        policy: DeliveryPolicy,
    ) -> Result<Option<super::outbox::Window>, Error> {
        let expires = self.cutoff(policy)?;
        Ok(
            (deadline(available, policy.timeout)? < expires).then_some(super::outbox::Window {
                now,
                available,
                expires,
            }),
        )
    }

    fn schedule(
        &self,
        result: &ResultKind,
        state: &mut Settlement,
        policy: DeliveryPolicy,
    ) -> Result<(), Error> {
        let now = state.available;
        let next = match result {
            ResultKind::Reissue(id) => {
                state.request_id.clone_from(id);
                state.outcome = Delivery::Retry;
                now
            }
            ResultKind::Retry(after) | ResultKind::Unknown(after) => {
                if !self.uncertain && matches!(result, ResultKind::Retry(_)) {
                    state.outcome = Delivery::Retry;
                }
                deadline(
                    now,
                    policy
                        .backoff(self.number)
                        .max(after.unwrap_or_default().min(policy.horizon)),
                )?
            }
            _ => unreachable!("only retryable outcomes are scheduled"),
        };
        if self.number < policy.max_attempts.get()
            && deadline(next, policy.timeout)? < self.cutoff(policy)?
        {
            state.available = next;
        } else if state.outcome == Delivery::Unknown {
            state.review("automatic_replay_ended");
        } else {
            state.outcome = Delivery::Dead;
            if let ResultKind::Retry(after) = result {
                let earliest = retry_at(now, *after, policy.horizon)?;
                state.fallback = self.fallback_window(now, earliest, policy)?;
            }
        }
        Ok(())
    }
}

fn retry_at(now: i64, after: Option<Duration>, horizon: Duration) -> Result<i64, Error> {
    match after {
        Some(delay) if !delay.is_zero() => {
            deadline(now, delay.clamp(Duration::from_millis(1), horizon))
        }
        _ => Ok(now),
    }
}

pub(super) struct Settlement {
    pub outcome: Delivery,
    pub request_id: String,
    pub available: i64,
    pub receipt: Option<String>,
    pub reason: Option<&'static str>,
    pub fallback: Option<super::outbox::Window>,
}

impl Settlement {
    const fn review(&mut self, reason: &'static str) {
        self.outcome = Delivery::ManualReview;
        self.reason = Some(reason);
    }
    pub const fn status(&self) -> &'static str {
        match self.outcome {
            Delivery::Idle => unreachable!(),
            Delivery::Accepted => "accepted",
            Delivery::Advanced => "pending",
            Delivery::Retry => "retryable_pre_dispatch",
            Delivery::Unknown => "outcome_unknown",
            Delivery::Conflict => "permanent_conflict",
            Delivery::Dead => "dead",
            Delivery::ManualReview => "manual_review",
        }
    }
}

fn classify_http(error: &sdk::Error) -> ResultKind {
    match error.http_error() {
        Some(http) if matches!(http.status(), 401 | 403 | 404 | 405 | 429) => {
            ResultKind::Retry(http.retry_after())
        }
        Some(http) if http.status() != 409 && error.is_permanent() => ResultKind::Rejected,
        other => ResultKind::Unknown(other.and_then(iris_client::HttpError::retry_after)),
    }
}
