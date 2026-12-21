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
mod legacy;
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NoticeSchema {
    Conditional,
    SingleQuestion,
    Published,
    Binary,
}

impl NoticeSchema {
    fn image(self, row: &Row<'_>) -> sqlitedb::rusqlite::Result<Option<bytes::Bytes>> {
        if self != Self::Binary {
            return Ok(None);
        }
        let data: Option<Vec<u8>> = row.get("image_bytes")?;
        Ok(data.map(bytes::Bytes::from))
    }
}

struct Attempt {
    admission: Option<outbox::Waiting>,
    legacy: Option<Box<legacy::Notice>>,
    id: i64,
    message_id: String,
    phase: String,
    ordinal: u32,
    room: String,
    request_id: String,
    payload: String,
    image: Option<bytes::Bytes>,
    hash: String,
    uncertain: bool,
    superseded: bool,
    number: u32,
    generation: Option<u32>,
    first: Option<i64>,
    expires: i64,
    cursor: u32,
    token: String,
    began: i64,
    until: i64,
}

impl Attempt {
    fn load(
        row: &Row<'_>,
        lease: std::ops::Range<i64>,
        tx: &Transaction<'_>,
        schema: NoticeSchema,
    ) -> sqlitedb::rusqlite::Result<Self> {
        let history = outbox::History::read(row)?;
        let message_id: String = row.get(1)?;
        let phase: String = row.get(2)?;
        let ordinal = row.get(3)?;
        let cursor = row.get(12)?;
        let base = outbox::request_id(&message_id, &phase, ordinal, cursor);
        let generation = history.generation(&base);
        let id = row.get(0)?;
        let payload: String = row.get(6)?;
        let waiting = matches!(
            phase.as_str(),
            "waiting" | "queued_waiting" | "chain_waiting"
        );
        let admission =
            if matches!(schema, NoticeSchema::Published | NoticeSchema::Binary) && waiting {
                outbox::Waiting::load(tx, id)?
            } else {
                None
            };
        let mut attempt = Self {
            id,
            admission,
            legacy: None,
            message_id,
            phase,
            ordinal,
            room: row.get(4)?,
            uncertain: history.uncertain(),
            request_id: history.request_id,
            payload,
            hash: history.hash,
            image: schema.image(row)?,
            generation,
            number: history.attempts.checked_add(1).ok_or(
                sqlitedb::rusqlite::Error::IntegralValueOutOfRange(9, i64::from(u32::MAX)),
            )?,
            first: history.first,
            expires: history.expires,
            cursor,
            superseded: row.get(13)?,
            token: Uuid::new_v4().to_string(),
            began: lease.start,
            until: lease.end,
        };
        if waiting && attempt.admission.is_none() && generation.is_some_and(|n| n > 0) {
            attempt.legacy = legacy::Notice::load(tx, &attempt, schema)?;
        }
        Ok(attempt)
    }
}

#[derive(Clone)]
pub struct Sweep {
    pub remaining: u32,
    pub end: tokio::time::Instant,
    pub stop: tokio_util::sync::CancellationToken,
}

impl Sweep {
    fn permits_claim(&self) -> bool {
        self.remaining > 0 && !self.stop.is_cancelled() && tokio::time::Instant::now() < self.end
    }
}

enum Selected {
    Ready(Box<Attempt>),
    Reviewed,
}

type Step = (Delivery, Result<Option<Selected>, Error>);

fn claim_next(tx: &Transaction<'_>, now: i64, lease: Duration) -> Result<Option<Selected>, Error> {
    let until = deadline(now, lease)?;
    let Some((id, attempt)) = tx
        .prepare_cached(DUE)?
        .query_row([now], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                (!row.get::<_, bool>("legacy_image")?)
                    .then(|| Attempt::load(row, now..until, tx, NoticeSchema::Binary)),
            ))
        })
        .optional()?
    else {
        return Ok(None);
    };
    let reason = match attempt.transpose().map_err(Error::stored) {
        Ok(None) | Err(Error::InvalidData) => "invalid_stored_payload",
        Ok(Some(attempt)) if attempt.generation.is_some() => {
            return begin(tx, attempt).map(Some);
        }
        Ok(Some(attempt)) if attempt.uncertain && attempt.first.is_none() => "missing_attempt_time",
        Ok(Some(_)) => "unmatched_request_id",
        Err(error) => return Err(error),
    };
    if tx.execute(
        include_str!("queries/reply_review.sql"),
        params![id, now, reason],
    )? != 1
    {
        return Err(Error::Fenced);
    }
    Ok(Some(Selected::Reviewed))
}

fn begin(tx: &Transaction<'_>, attempt: Attempt) -> Result<Selected, Error> {
    if tx.prepare_cached(BEGIN)?.execute(params![
        attempt.id,
        attempt.token,
        attempt.until,
        attempt.began
    ])? != 1
    {
        return Err(Error::Fenced);
    }
    Ok(Selected::Ready(Box::new(attempt)))
}

pub(super) fn validate_pending(
    tx: &Transaction<'_>,
    now: i64,
    prefix: &str,
    schema: NoticeSchema,
) -> Result<(), Error> {
    let mut query = tx.prepare(if schema == NoticeSchema::Binary {
        include_str!("queries/check_replies.sql")
    } else {
        include_str!("queries/check_legacy_replies.sql")
    })?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let mut attempt = Attempt::load(row, now..now, tx, schema).map_err(Error::stored)?;
        if schema != NoticeSchema::Binary
            && let Some(old) =
                super::reply_media::convert(&attempt.payload, &attempt.room, &attempt.hash)?
        {
            attempt.image = Some(old.bytes);
            attempt.payload = old.payload;
            attempt.hash = old.hash;
        }
        if attempt.generation.is_none() {
            return Err(Error::InvalidData);
        }
        attempt.prepare(prefix)?;
    }
    Ok(())
}

pub struct Publisher {
    store: Arc<Store>,
    policy: DeliveryPolicy,
    prefix: Box<str>,
}

impl Publisher {
    pub fn new(store: Arc<Store>, policy: DeliveryPolicy) -> Result<Self, Error> {
        policy.validate()?;
        Ok(Self {
            store,
            policy,
            prefix: crate::command::DEFAULT_PREFIX.into(),
        })
    }

    #[must_use]
    pub fn with_prefix(mut self, prefix: &str) -> Self {
        self.prefix = prefix.into();
        self
    }

    async fn claim(&self, sweep: Option<Sweep>) -> Result<Option<Selected>, Error> {
        let lease = self.policy.lease;
        self.store
            .write(Priority::Normal, move |tx, clock| {
                if sweep.is_some_and(|limit| !limit.permits_claim()) {
                    return Ok(None);
                }
                claim_next(tx, clock.now()?, lease)
            })
            .await
    }

    pub(crate) async fn sweep(&self, client: &Client, limit: Sweep) -> Result<bool, Error> {
        self.sweep_using(limit, async |message| {
            client
                .send_reply(&message.room, message.wire(), &message.meta)
                .await
        })
        .await
    }

    async fn sweep_using(
        &self,
        mut limit: Sweep,
        send: impl AsyncFnOnce(Request) -> Result<ReplyAcceptedResponse, iris_client::Error> + Copy,
    ) -> Result<bool, Error> {
        if !limit.permits_claim() {
            return Ok(false);
        }
        let mut item = self.claim(Some(limit.clone())).await?;
        while let Some(attempt) = item {
            limit.remaining -= 1;
            let (_, next) = self
                .deliver_claimed(attempt, send, Some(limit.clone()))
                .await?;
            item = next?;
        }
        Ok(limit.permits_claim())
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
        let Some(attempt) = self.claim(None).await? else {
            return Ok(Delivery::Idle);
        };
        let (outcome, _) = self.deliver_claimed(attempt, send, None).await?;
        Ok(outcome)
    }

    async fn deliver_claimed(
        &self,
        selected: Selected,
        send: impl AsyncFnOnce(Request) -> Result<ReplyAcceptedResponse, iris_client::Error>,
        next: Option<Sweep>,
    ) -> Result<Step, Error> {
        let meter = &self.store.activity.outbox;
        let _active = meter.tracker.begin_attempt(std::time::Instant::now());
        let result = match selected {
            Selected::Ready(attempt) => self.dispatch(*attempt, send, next).await,
            Selected::Reviewed => {
                let claimed = match next {
                    Some(limit) => self.claim(Some(limit)).await,
                    None => Ok(None),
                };
                Ok((Delivery::ManualReview, claimed))
            }
        };
        meter.totals.record_attempt(match result {
            Ok((Delivery::Accepted | Delivery::Advanced, _)) => AttemptOutcome::Success,
            Ok((Delivery::Unknown | Delivery::ManualReview, _)) | Err(Error::CommitUnknown(_)) => {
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
        next: Option<Sweep>,
    ) -> Result<Step, Error> {
        let Ok(Prepared {
            request,
            more,
            fallback,
        }) = attempt.prepare(&self.prefix)
        else {
            return self
                .settle(
                    attempt,
                    (ResultKind::Review("invalid_stored_payload"), None),
                    next,
                )
                .await;
        };
        let kind = request.wire().kind_str();
        let outcome = if let Some(stop) = attempt.permit(self.store.now()?, self.policy)? {
            stop
        } else {
            match tokio::time::timeout(self.policy.timeout, send(request)).await {
                Ok(result) => attempt.classify(result, kind, more),
                Err(_) => ResultKind::Unknown(None),
            }
        };
        self.settle(attempt, (outcome, fallback), next).await
    }

    async fn settle(
        &self,
        attempt: Attempt,
        (outcome, fallback): (ResultKind, Option<outbox::Staged>),
        next: Option<Sweep>,
    ) -> Result<Step, Error> {
        let policy = self.policy;
        let options = super::settlement(policy.finish_timeout)?;
        let (delivery, admission, claimed) = self
            .store
            .write_with(options, move |tx, clock| {
                let now = clock.now()?;
                let mut result = attempt.finish(outcome, policy, now)?;
                let added = attempt.add_fallback(tx, &mut result, fallback)?;
                attempt.advance(tx, result.outcome, now)?;
                attempt.save(tx, &result, clock.now()?)?;
                let claimed = if next.is_some_and(|limit| limit.permits_claim()) {
                    clock
                        .now()
                        .and_then(|now| claim_next(tx, now, policy.lease))
                } else {
                    Ok(None)
                };
                Ok((result.outcome, added, claimed))
            })
            .await?;
        if let Some(state) = admission {
            self.store.activity.outbox.totals.record_admission(state);
        }
        Ok((delivery, claimed))
    }
}

impl Attempt {
    fn add_fallback(
        &self,
        tx: &Transaction<'_>,
        result: &mut outcome::Settlement,
        fallback: Option<outbox::Staged>,
    ) -> Result<Option<workercontract::AdmissionResult>, Error> {
        let Some((reply, window)) = fallback.zip(result.fallback) else {
            return Ok(None);
        };
        let source = outbox::Source {
            id: &self.message_id,
            room: &self.room,
        };
        match outbox::insert(tx, source, &reply, window) {
            Ok(admission) => Ok(Some(admission)),
            Err(Error::Identity | Error::CompletionConflict) => {
                result.review("fallback_conflict");
                Ok(Some(workercontract::AdmissionResult::Failed))
            }
            Err(error) => Err(error),
        }
    }

    fn advance(&self, tx: &Transaction<'_>, delivery: Delivery, now: i64) -> Result<(), Error> {
        if matches!(delivery, Delivery::Accepted | Delivery::Advanced) {
            let cursor = self.cursor.checked_add(1).ok_or(Error::InvalidData)?;
            if tx
                .prepare_cached(CURSOR)?
                .execute(params![self.id, cursor, now])?
                != 1
            {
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
        if tx.prepare_cached(SETTLE)?.execute(params![
            self.id,
            self.token,
            end,
            result.status(),
            result.request_id,
            result.available,
            result.receipt,
            result.reason,
            deadline(end, REPLY_ADMISSION_RETENTION)?
        ])? != 1
        {
            return Err(Error::Fenced);
        }
        Ok(())
    }
}
