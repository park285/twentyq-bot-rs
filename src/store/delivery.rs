use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use iris_client::{
    Client, REPLY_ADMISSION_RETENTION, REPLY_AUTOMATIC_REPLAY_HORIZON, ReplyAcceptedResponse,
};
use sqlitedb::Priority;
use sqlitedb::rusqlite::{OptionalExtension, Row, Transaction, params};
use uuid::Uuid;

use super::{Error, Store, deadline, outbox};
use outcome::ResultKind;
use payload::{Prepared, Request};

use workercontract::AttemptOutcome;
mod outcome;
mod payload;
#[cfg(test)]
mod tests;

const DUE: &str = include_str!("queries/reply_due.sql");
const BEGIN: &str = include_str!("queries/reply_begin.sql");
const SETTLE: &str = include_str!("queries/reply_settle.sql");
const CURSOR: &str = include_str!("queries/reply_cursor.sql");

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

    fn backoff(self, attempt: u32) -> Duration {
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
    Idle,
    Advanced,
    Accepted,
    Retry,
    Unknown,
    Dead,
    Conflict,
    ManualReview,
}

struct Attempt {
    id: i64,
    message_id: String,
    phase: String,
    ordinal: u32,
    room: String,
    request_id: String,
    payload: String,
    hash: String,
    uncertain: bool,
    number: u32,
    first: Option<i64>,
    expires: i64,
    cursor: u32,
    token: String,
    began: i64,
    until: i64,
}

impl Attempt {
    fn load(row: &Row<'_>, began: i64, until: i64) -> sqlitedb::rusqlite::Result<Self> {
        let previous: String = row.get(8)?;
        Ok(Self {
            id: row.get(0)?,
            message_id: row.get(1)?,
            phase: row.get(2)?,
            ordinal: row.get(3)?,
            room: row.get(4)?,
            request_id: row.get(5)?,
            payload: row.get(6)?,
            hash: row.get(7)?,
            uncertain: matches!(previous.as_str(), "submitting" | "outcome_unknown"),
            number: row.get::<_, u32>(9)?.saturating_add(1),
            first: row.get(10)?,
            expires: row.get(11)?,
            cursor: row.get(12)?,
            token: Uuid::new_v4().to_string(),
            began,
            until,
        })
    }
}

pub struct Publisher {
    store: Arc<Store>,
    policy: DeliveryPolicy,
}

impl Publisher {
    pub fn new(store: Arc<Store>, policy: DeliveryPolicy) -> Result<Self, Error> {
        policy.validate()?;
        Ok(Self { store, policy })
    }

    async fn claim(&self) -> Result<Option<Attempt>, Error> {
        let lease = self.policy.lease;
        self.store
            .write(Priority::Normal, move |tx, clock| {
                let now = clock.now()?;
                let until = deadline(now, lease)?;
                let Some(attempt) = tx
                    .query_row(DUE, [now], |row| Attempt::load(row, now, until))
                    .optional()?
                else {
                    return Ok(None);
                };
                if tx.execute(BEGIN, params![attempt.id, attempt.token, until, now])? != 1 {
                    return Err(Error::Fenced);
                }
                Ok(Some(attempt))
            })
            .await
    }

    pub async fn deliver_once(&self, client: &Client) -> Result<Delivery, Error> {
        self.deliver_using(async |message| {
            client
                .send_reply(&message.room, message.wire(), &message.meta)
                .await
        })
        .await
    }

    async fn deliver_using(
        &self,
        send: impl AsyncFnOnce(Request) -> Result<ReplyAcceptedResponse, iris_client::Error>,
    ) -> Result<Delivery, Error> {
        let Some(attempt) = self.claim().await? else {
            return Ok(Delivery::Idle);
        };
        let meter = &self.store.activity.outbox;
        let _active = meter.tracker.begin_attempt(std::time::Instant::now());
        let result = self.dispatch(attempt, send).await;
        meter.totals.record_attempt(match result {
            Ok(Delivery::Accepted | Delivery::Advanced) => AttemptOutcome::Success,
            Ok(Delivery::Unknown | Delivery::ManualReview) | Err(Error::CommitUnknown(_)) => {
                AttemptOutcome::OutcomeUnknown
            }
            Err(Error::Fenced) => AttemptOutcome::Canceled,
            _ => AttemptOutcome::Failed,
        });
        result
    }

    async fn dispatch(
        &self,
        attempt: Attempt,
        send: impl AsyncFnOnce(Request) -> Result<ReplyAcceptedResponse, iris_client::Error>,
    ) -> Result<Delivery, Error> {
        let Ok(Prepared {
            request,
            more,
            fallback,
        }) = attempt.prepare()
        else {
            return self
                .settle(attempt, ResultKind::Review("invalid_stored_payload"), None)
                .await;
        };
        let kind = request.wire().kind_str();
        let outcome = if let Some(stop) = attempt.permit(self.store.now()?, self.policy)? {
            stop
        } else {
            match tokio::time::timeout(self.policy.timeout, send(request)).await {
                Ok(result) => attempt.classify(result, kind, more),
                Err(_) => ResultKind::Unknown,
            }
        };
        self.settle(attempt, outcome, fallback).await
    }

    async fn settle(
        &self,
        attempt: Attempt,
        outcome: ResultKind,
        fallback: Option<outbox::Staged>,
    ) -> Result<Delivery, Error> {
        let policy = self.policy;
        let options = super::settlement(policy.finish_timeout)?;
        let (delivery, admission) = self
            .store
            .write_with(options, move |tx, clock| {
                let now = clock.now()?;
                let result = attempt.finish(outcome, policy, now)?;
                attempt.advance(tx, result.outcome, now)?;
                let added = if let Some(reply) = fallback
                    && matches!(result.outcome, Delivery::Dead | Delivery::Conflict)
                {
                    Some(outbox::insert(
                        tx,
                        outbox::Source {
                            id: &attempt.message_id,
                            room: &attempt.room,
                        },
                        &reply,
                        now,
                    )?)
                } else {
                    None
                };
                attempt.save(tx, &result, clock.now()?)?;
                Ok((result.outcome, added))
            })
            .await?;
        if let Some(state) = admission {
            self.store.activity.outbox.totals.record_admission(state);
        }
        Ok(delivery)
    }
}

impl Attempt {
    fn advance(&self, tx: &Transaction<'_>, delivery: Delivery, now: i64) -> Result<(), Error> {
        if matches!(delivery, Delivery::Accepted | Delivery::Advanced) {
            let cursor = self.cursor.checked_add(1).ok_or(Error::InvalidData)?;
            if tx.execute(CURSOR, params![self.id, cursor, now])? != 1 {
                return Err(Error::Fenced);
            }
        }
        Ok(())
    }

    fn save(
        &self,
        tx: &Transaction<'_>,
        result: &outcome::Settlement,
        end: i64,
    ) -> Result<(), Error> {
        if tx.execute(
            SETTLE,
            params![
                self.id,
                self.token,
                end,
                result.status(),
                result.request_id,
                result.available,
                result.receipt,
                result.reason,
                deadline(end, REPLY_ADMISSION_RETENTION)?
            ],
        )? != 1
        {
            return Err(Error::Fenced);
        }
        Ok(())
    }
}
