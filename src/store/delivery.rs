use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use iris_client::{
    Client, REPLY_ADMISSION_RETENTION, REPLY_AUTOMATIC_REPLAY_HORIZON, ReplyAcceptedResponse,
};
use sqlitedb::Priority;
use sqlitedb::rusqlite::{OptionalExtension, Row, Transaction, params};
use uuid::Uuid;

use super::{Error, Store, deadline, outbox};
use crate::diagnostics::LOG;
use outcome::ResultKind;
use payload::{Prepared, Request};

use workercontract::AttemptOutcome;
mod legacy;
mod outcome;
mod payload;
#[cfg(test)]
mod tests;

pub(super) const DUE: &str = concat!(
    include_str!("queries/reply_attempt.sql"),
    include_str!("queries/reply_joins.sql"),
    include_str!("queries/reply_due.sql"),
    include_str!("queries/reply_unblocked.sql"),
    "ORDER BY o.available_at, o.created_at, o.id LIMIT 1"
);
pub(super) const EXPIRING: &str = concat!(
    "SELECT o.available_at, o.created_at, o.id FROM iris_reply_outbox AS o ",
    include_str!("queries/reply_due.sql"),
    include_str!("queries/reply_unblocked.sql"),
    "ORDER BY o.available_at, o.created_at, o.id LIMIT ?5"
);
pub(super) const PREDECESSOR: &str = concat!(
    include_str!("queries/reply_predecessor.sql"),
    include_str!("queries/reply_unblocked.sql"),
);
pub(super) const RECHECK: &str = concat!(
    include_str!("queries/reply_attempt.sql"),
    "NOT INDEXED ",
    include_str!("queries/reply_joins.sql"),
    include_str!("queries/reply_due.sql"),
    include_str!("queries/reply_unblocked.sql"),
    "AND o.id = ?5 AND o.available_at = ?6 AND o.created_at = ?7"
);
pub(super) const FOLLOWING: &str = concat!(
    include_str!("queries/reply_following.sql"),
    include_str!("queries/reply_due.sql"),
    include_str!("queries/reply_unblocked.sql"),
);

const BEGIN: &str = include_str!("queries/reply_begin.sql");
const SETTLE: &str = include_str!("queries/reply_settle.sql");
const CURSOR: &str = include_str!("queries/reply_cursor.sql");

#[derive(Eq, PartialEq, Ord, PartialOrd)]
struct Candidate {
    available_at: i64,
    created_at: i64,
    id: i64,
}

impl Candidate {
    fn read(row: &Row<'_>) -> sqlitedb::rusqlite::Result<Self> {
        Ok(Self {
            available_at: row.get(0)?,
            created_at: row.get(1)?,
            id: row.get(2)?,
        })
    }
}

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

    fn expiry_bounds(self, now: i64, key: i64) -> Result<[i64; 5], Error> {
        let end = deadline(now, self.timeout)?;
        Ok([
            now,
            end,
            end.saturating_sub(deadline(0, self.horizon)?),
            i64::from(self.max_attempts.get()),
            key,
        ])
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
    fn expiry_pages(mut self) -> [Self; 2] {
        let first = Self {
            remaining: self.remaining.min(1),
            ..self.clone()
        };
        self.remaining -= first.remaining;
        [first, self]
    }

    fn permits_claim(&self) -> bool {
        self.remaining > 0 && !self.stop.is_cancelled() && tokio::time::Instant::now() < self.end
    }
}

enum Selected {
    Ready(Box<Attempt>),
    Reviewed,
}

impl Selected {
    fn expire(
        self,
        tx: &Transaction<'_>,
        now: i64,
        policy: DeliveryPolicy,
        prefix: &str,
    ) -> Result<Delivery, Error> {
        let Self::Ready(attempt) = self else {
            return Ok(Delivery::ManualReview);
        };
        let outcome = if attempt.prepare(prefix).is_err() {
            ResultKind::Review("invalid_stored_payload")
        } else {
            attempt.permit(now, policy)?.ok_or(Error::InvalidData)?
        };
        let result = attempt.finish(outcome, policy, now)?;
        attempt.save(tx, &result, now, None)?;
        Ok(result.outcome)
    }
}

type Step = (Delivery, Result<Option<Selected>, Error>);

fn report_delivery(
    log: impl FnOnce(String),
    submission: &'static str,
    result: &Result<Step, Error>,
) -> AttemptOutcome {
    use AttemptOutcome::{Canceled, Failed, OutcomeUnknown, Success};

    let (level, outcome, attempt) = match result {
        Ok((Delivery::Accepted, _)) => ("info", "accepted", Success),
        Ok((Delivery::Advanced, _)) => ("info", "advanced", Success),
        Ok((Delivery::Retry, _)) => ("warn", "retry", Failed),
        Ok((Delivery::Unknown, _)) => ("warn", "outcome_unknown", OutcomeUnknown),
        Ok((Delivery::ManualReview, _)) => ("error", "manual_review", OutcomeUnknown),
        Ok((Delivery::Conflict, _)) => ("error", "permanent_conflict", Failed),
        Ok((Delivery::Dead, _)) => ("warn", "dead", Failed),
        Err(Error::CommitUnknown(_)) => ("error", "commit_unknown", OutcomeUnknown),
        Err(Error::Fenced) => ("warn", "fenced", Canceled),
        Err(_) => ("error", "failed", Failed),
    };
    log(format!(
        "level={level} event=reply_delivery submission={submission} result={outcome}\n"
    ));
    attempt
}

fn claim_next(tx: &Transaction<'_>, now: i64, lease: Duration) -> Result<Option<Selected>, Error> {
    match select_next(tx, now, lease, DUE, params![now, None::<i64>, 0, 0])? {
        Some(Selected::Ready(attempt)) => begin(tx, attempt).map(Some),
        other => Ok(other),
    }
}

fn select_next(
    tx: &Transaction<'_>,
    now: i64,
    lease: Duration,
    query: &str,
    bounds: impl sqlitedb::rusqlite::Params,
) -> Result<Option<Selected>, Error> {
    let until = deadline(now, lease)?;
    let Some((id, attempt)) = tx
        .prepare_cached(query)?
        .query_row(bounds, |row| {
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
            return Ok(Some(Selected::Ready(Box::new(attempt))));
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

fn begin(tx: &Transaction<'_>, attempt: Box<Attempt>) -> Result<Selected, Error> {
    if tx.prepare_cached(BEGIN)?.execute(params![
        attempt.id,
        attempt.token,
        attempt.until,
        attempt.began
    ])? != 1
    {
        return Err(Error::Fenced);
    }
    Ok(Selected::Ready(attempt))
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

fn settle_expiries(
    tx: &Transaction<'_>,
    mut time: impl FnMut() -> Result<i64, Error>,
    policy: DeliveryPolicy,
    prefix: &str,
    mut candidates: BTreeSet<Candidate>,
    mut limit: Sweep,
    recheck_at: Option<i64>,
) -> Result<(Vec<Delivery>, Option<Candidate>), Error> {
    let mut outcomes = Vec::new();
    while limit.permits_claim()
        && let Some(candidate) = candidates.pop_first()
    {
        let now = time()?;
        if recheck_at.is_some_and(|cutoff| now >= cutoff) {
            break;
        }
        let [at, end, horizon, attempts, id] = policy.expiry_bounds(now, candidate.id)?;
        let bounds = [
            at,
            end,
            horizon,
            attempts,
            id,
            candidate.available_at,
            candidate.created_at,
        ];
        let Some(selected) = select_next(tx, now, policy.lease, RECHECK, bounds)? else {
            continue;
        };
        outcomes.push(selected.expire(tx, now, policy, prefix)?);
        limit.remaining -= 1;
        if !limit.permits_claim() {
            break;
        }
        let bounds = policy.expiry_bounds(time()?, candidate.id)?;
        for row in tx
            .prepare_cached(FOLLOWING)?
            .query_map(bounds, Candidate::read)?
        {
            candidates.insert(row?);
        }
    }
    let deferred = if outcomes.is_empty() {
        candidates.pop_first()
    } else {
        None
    };
    Ok((outcomes, deferred))
}

struct Deferred {
    head: Candidate,
    recheck_at: i64,
}

pub struct Publisher {
    store: Arc<Store>,
    policy: DeliveryPolicy,
    prefix: Box<str>,
    deferred: Mutex<Option<Deferred>>,
}

impl Publisher {
    pub fn new(store: Arc<Store>, policy: DeliveryPolicy) -> Result<Self, Error> {
        policy.validate()?;
        Ok(Self {
            store,
            policy,
            prefix: crate::command::DEFAULT_PREFIX.into(),
            deferred: Mutex::default(),
        })
    }

    #[must_use]
    pub fn with_prefix(mut self, prefix: &str) -> Self {
        self.prefix = prefix.into();
        self
    }

    pub(crate) async fn has_due(&self) -> Result<bool, Error> {
        let now = self.store.now()?;
        self.store
            .db
            .read(move |db| {
                Ok(db
                    .prepare_cached(DUE)?
                    .exists(params![now, None::<i64>, 0, 0])?)
            })
            .await
    }

    pub(crate) async fn expire_due(&self, limit: Sweep) -> Result<(), Error> {
        for page in limit.expiry_pages() {
            if !self.expire_page(page).await? {
                break;
            }
        }
        Ok(())
    }

    fn deferred_expiry(&self) -> std::sync::MutexGuard<'_, Option<Deferred>> {
        self.deferred
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn expire_page(&self, limit: Sweep) -> Result<bool, Error> {
        if !limit.permits_claim() {
            return Ok(false);
        }
        let deferred = self.deferred_expiry().take();
        if let Some(deferred) = deferred
            && self.store.now()? < deferred.recheck_at
        {
            if self
                .settle_page(
                    limit.clone(),
                    BTreeSet::from([deferred.head]),
                    Some(deferred.recheck_at),
                )
                .await?
            {
                return Ok(true);
            }
            if !limit.permits_claim() {
                return Ok(false);
            }
        }
        let candidates = self.expiry_candidates(limit.remaining).await?;
        self.settle_page(limit, candidates, None).await
    }

    async fn expiry_candidates(&self, count: u32) -> Result<BTreeSet<Candidate>, Error> {
        let bounds = self
            .policy
            .expiry_bounds(self.store.now()?, i64::from(count))?;
        self.store
            .db
            .read(move |db| {
                Ok(db
                    .prepare_cached(EXPIRING)?
                    .query_map(bounds, Candidate::read)?
                    .collect::<Result<BTreeSet<_>, _>>()?)
            })
            .await
    }

    async fn predecessor_cutoff(&self, head: &Candidate) -> Result<i64, Error> {
        let timeout = deadline(0, self.policy.timeout)?;
        let bounds = [
            head.available_at,
            head.created_at,
            head.id,
            i64::from(self.policy.max_attempts.get()),
            timeout,
            deadline(0, self.policy.horizon)? - timeout,
        ];
        let recheck_at = self
            .store
            .db
            .read(move |db| -> Result<Option<i64>, Error> {
                Ok(db
                    .prepare_cached(PREDECESSOR)?
                    .query_one(bounds, |row| row.get(0))?)
            })
            .await?;
        Ok(recheck_at.unwrap_or(i64::MAX))
    }

    async fn settle_page(
        &self,
        limit: Sweep,
        mut candidates: BTreeSet<Candidate>,
        recheck_at: Option<i64>,
    ) -> Result<bool, Error> {
        if candidates.is_empty() {
            return Ok(false);
        }
        let stop = limit.stop.clone();
        let (outcomes, deferred) = if limit.permits_claim() {
            let policy = self.policy;
            let prefix = self.prefix.clone();
            self.store
                .write(Priority::Normal, move |tx, clock| {
                    settle_expiries(
                        tx,
                        || clock.now(),
                        policy,
                        &prefix,
                        candidates,
                        limit,
                        recheck_at,
                    )
                })
                .await?
        } else {
            (Vec::new(), candidates.pop_first())
        };
        if let Some(head) = deferred
            && !stop.is_cancelled()
        {
            let recheck_at = match recheck_at {
                Some(cutoff) => cutoff,
                None => self.predecessor_cutoff(&head).await?,
            };
            *self.deferred_expiry() = Some(Deferred { head, recheck_at });
        }
        let progressed = !outcomes.is_empty();
        for delivery in outcomes {
            let result = Ok((delivery, Ok(None)));
            report_delivery(|line| LOG.send(line), "not_attempted", &result);
        }
        Ok(progressed)
    }

    async fn claim(&self, sweep: Sweep) -> Result<Option<Selected>, Error> {
        *self.deferred_expiry() = None;
        let lease = self.policy.lease;
        self.store
            .write(Priority::Normal, move |tx, clock| {
                if !sweep.permits_claim() {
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
        let log = LazyLock::force(&LOG);
        let mut item = self.claim(limit.clone()).await?;
        while let Some(attempt) = item {
            limit.remaining -= 1;
            let (delivery, next) = self
                .deliver_claimed(attempt, send, limit.clone(), |line| log.send(line))
                .await?;
            item = next?;
            if item.is_none() && !matches!(delivery, Delivery::Accepted | Delivery::Advanced) {
                return Ok(false);
            }
        }
        Ok(limit.permits_claim())
    }

    async fn deliver_claimed(
        &self,
        selected: Selected,
        send: impl AsyncFnOnce(Request) -> Result<ReplyAcceptedResponse, iris_client::Error>,
        next: Sweep,
        log: impl FnOnce(String),
    ) -> Result<Step, Error> {
        let meter = &self.store.activity.outbox;
        let _active = meter.tracker.begin_attempt(std::time::Instant::now());
        let mut submission = "not_attempted";
        let result = match selected {
            Selected::Ready(attempt) => self.dispatch(*attempt, send, next, &mut submission).await,
            Selected::Reviewed => Ok((Delivery::ManualReview, self.claim(next).await)),
        };
        meter
            .totals
            .record_attempt(report_delivery(log, submission, &result));
        result
    }

    async fn dispatch(
        &self,
        attempt: Attempt,
        send: impl AsyncFnOnce(Request) -> Result<ReplyAcceptedResponse, iris_client::Error>,
        next: Sweep,
        submission: &mut &'static str,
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
                    ResultKind::Review("invalid_stored_payload"),
                    None,
                    next,
                )
                .await;
        };
        let kind = request.wire().kind_str();
        let outcome = if let Some(stop) = attempt.permit(self.store.now()?, self.policy)? {
            stop
        } else {
            let disposition = match tokio::time::timeout(self.policy.timeout, send(request)).await {
                Ok(result) => attempt.classify(result, kind, more),
                Err(_) => ResultKind::Unknown(None),
            };
            *submission = match disposition {
                ResultKind::Accepted { .. } => "queued",
                ResultKind::Unknown(_) => "unknown",
                ResultKind::Retry(_) => "retryable",
                ResultKind::Reissue(_) | ResultKind::Conflict | ResultKind::Stop => "conflict",
                ResultKind::Rejected => "rejected",
                ResultKind::Review(_) => "review",
            };
            disposition
        };
        self.settle(attempt, outcome, fallback, next).await
    }

    async fn settle(
        &self,
        attempt: Attempt,
        outcome: ResultKind,
        fallback: Option<outbox::Staged>,
        next: Sweep,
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
                attempt.save(tx, &result, clock.now()?, Some(&attempt.token))?;
                let claimed = if matches!(result.outcome, Delivery::Accepted | Delivery::Advanced)
                    && next.permits_claim()
                {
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
        token: Option<&str>,
    ) -> Result<(), Error> {
        if tx.prepare_cached(SETTLE)?.execute(params![
            self.id,
            token,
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
