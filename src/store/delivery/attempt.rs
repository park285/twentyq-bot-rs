use crate::store::{clock::deadline, error::Error, outbox};
use iris_client::REPLY_AUTOMATIC_REPLAY_HORIZON;
use std::num::NonZeroU32;
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub struct DeliveryPolicy {
    pub timeout: Duration,
    pub lease: Duration,
    pub finish_timeout: Duration,
    pub horizon: Duration,
    pub max_attempts: NonZeroU32,
    pub retry_base: Duration,
    pub retry_max: Duration,
}

impl DeliveryPolicy {
    pub(crate) fn validate(self) -> Result<(), Error> {
        if self.timeout.as_millis() == 0
            || self.finish_timeout.as_millis() == 0
            || self.timeout.saturating_add(self.finish_timeout) > self.lease
            || self.lease >= self.horizon
            || self.horizon > REPLY_AUTOMATIC_REPLAY_HORIZON
            || self.retry_base.as_millis() == 0
            || self.retry_base > self.retry_max
            || self.retry_max >= self.horizon
        {
            return Err(Error::Time);
        }
        Ok(())
    }

    pub(super) fn expiry_bounds(self, now: i64, key: i64) -> Result<[i64; 5], Error> {
        let end = deadline(now, self.timeout)?;
        Ok([
            now,
            end,
            end.saturating_sub(deadline(0, self.horizon)?),
            i64::from(self.max_attempts.get()),
            key,
        ])
    }

    pub(super) fn backoff(self, attempt: u32) -> Duration {
        self.retry_base
            .saturating_mul(
                1u32.checked_shl(attempt.saturating_sub(1))
                    .unwrap_or(u32::MAX),
            )
            .min(self.retry_max)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Delivery {
    Advanced,
    Accepted,
    Retry,
    Unknown,
    Dead,
    Conflict,
    ManualReview,
}

pub(super) struct Attempt {
    pub(super) admission: Option<outbox::Waiting>,
    pub(super) id: i64,
    pub(super) message_id: String,
    pub(super) phase: String,
    pub(super) ordinal: u32,
    pub(super) room: String,
    pub(super) request_id: String,
    pub(super) payload: String,
    pub(super) image: Option<bytes::Bytes>,
    pub(super) hash: String,
    pub(super) uncertain: bool,
    pub(super) superseded: bool,
    pub(super) number: u32,
    pub(super) generation: Option<u32>,
    pub(super) first: Option<i64>,
    pub(super) expires: i64,
    pub(super) cursor: u32,
    pub(super) token: String,
    pub(super) began: i64,
    pub(super) until: i64,
}
