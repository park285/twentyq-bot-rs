use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlitedb::Priority;
use sqlitedb::rusqlite::{OptionalExtension, Transaction, params};
use uuid::Uuid;

use super::{Clock, Error, Store, deadline, outbox};
use crate::command::Condition;
use crate::scope;
use crate::turn::{Reply, Turn};

const INBOX_BEGIN: &str = include_str!("queries/inbox_begin_model.sql");
const PENDING_BEGIN: &str = include_str!("queries/pending_begin_model.sql");
const INBOX_CLAIM: &str = include_str!("queries/inbox_claim.sql");
const INBOX_RENEW: &str = include_str!("queries/inbox_renew.sql");
const INBOX_COMPLETE: &str = include_str!("queries/inbox_complete.sql");
const INBOX_RELEASE: &str = include_str!("queries/inbox_release.sql");
const INBOX_REVIEW: &str = include_str!("queries/inbox_review.sql");
const ACQUIRE: &str = include_str!("queries/scope_acquire.sql");
const RENEW: &str = include_str!("queries/scope_renew.sql");
const RELEASE: &str = include_str!("queries/scope_release.sql");
const REMOVE_EXPIRED: &str = include_str!("queries/pending_remove_expired.sql");
const CAPACITY: &str = include_str!("queries/pending_capacity.sql");
const INSERT: &str = include_str!("queries/pending_insert.sql");
const REFRESH: &str = include_str!("queries/pending_refresh.sql");
const PENDING_CLAIM: &str = include_str!("queries/pending_claim.sql");
const PENDING_DUE: &str = include_str!("queries/pending_due.sql");
const PENDING_RENEW: &str = include_str!("queries/pending_renew.sql");
const CONTINUE: &str = include_str!("queries/pending_continue.sql");
const PENDING_COMPLETE: &str = include_str!("queries/pending_complete.sql");
const PENDING_DEAD: &str = include_str!("queries/pending_dead.sql");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifetime {
    Row,
    Queue,
}

#[derive(Clone, Copy, Debug)]
pub struct QueueLimits {
    pub capacity: std::num::NonZeroU32,
    pub ttl: Duration,
    pub lifetime: Lifetime,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Pending {
    #[serde(default, skip_serializing)]
    pub user_id: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub room_id: String,
    pub message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    pub is_chain_batch: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batch_questions: Vec<String>,
    #[serde(default, skip_serializing_if = "is_always")]
    pub chain_condition: Condition,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub chain_step: u32,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes a shared reference"
)]
const fn is_always(condition: &Condition) -> bool {
    matches!(condition, Condition::Always)
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes a shared reference"
)]
const fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl Pending {
    pub(super) fn decode(scope_id: &str, user: String, payload: &str) -> Result<Self, Error> {
        let mut item: Self = jsonv::from_str(payload).map_err(|_| Error::InvalidData)?;
        if !item.user_id.is_empty() && item.user_id != user {
            return Err(Error::Identity);
        }
        item.user_id = user;
        item.validate()?;
        scope::Scope::from_pending(scope_id, &item.room_id, item.thread_id.as_deref())
            .ok_or(Error::Identity)?;
        Ok(item)
    }

    fn validate(&self) -> Result<(), Error> {
        if self.user_id.trim().is_empty()
            || self.message_id.trim().is_empty()
            || self.is_chain_batch == self.batch_questions.is_empty()
            || self.batch_questions.iter().any(|s| s.trim().is_empty())
            || (!self.is_chain_batch && self.content.trim().is_empty())
        {
            return Err(Error::InvalidData);
        }
        Ok(())
    }
}

pub(super) enum Source {
    Inbox { message_token: String, body: String },
    Pending { scope_id: String, item: Pending },
    InvalidPending,
}

pub struct Claim {
    pub(super) source: Source,
    lease: Lease,
}

#[derive(Clone)]
struct Lease {
    id: i64,
    token: String,
    ordering_key: String,
    attempts: u32,
    model_started: bool,
    lane: Lane,
}

#[derive(Clone, Copy)]
enum Lane {
    Inbox,
    Pending,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Admission {
    Queued(i64),
    Duplicate,
    Full,
}

#[derive(Clone, Copy, Debug)]
pub struct FailurePolicy {
    pub timeout: Duration,
    pub dead_retention: Duration,
}

#[derive(Clone, Copy, Debug)]
pub enum Failure {
    RetryAfter(Duration),
    Exhausted,
    InconsistentIdentity,
    CallbackTimeout,
}

#[derive(Clone, Copy)]
pub(super) enum Settlement {
    Complete,
    Discard(&'static str),
    Continue,
}

const fn owned(affected: usize) -> Result<(), Error> {
    if affected == 1 {
        Ok(())
    } else {
        Err(Error::Fenced)
    }
}

impl Claim {
    pub(super) fn conflict(
        &self,
        tx: &Transaction<'_>,
        clock: &Clock,
        retention: Duration,
    ) -> Result<(), Error> {
        let now = clock.now()?;
        let expiry = Expiry {
            now,
            until: deadline(now, retention)?,
        };
        owned(
            self.lease
                .quarantine(tx, "completion_payload_conflict", expiry)?,
        )?;
        self.lease.unlock(tx, clock.now()?)
    }

    pub(crate) const fn model_started(&self) -> bool {
        self.lease.model_started
    }

    pub const fn attempts(&self) -> u32 {
        self.lease.attempts
    }

    pub(super) fn ordering_key(&self) -> &str {
        &self.lease.ordering_key
    }

    pub(super) fn settle(
        &self,
        tx: &Transaction<'_>,
        clock: &Clock,
        action: Settlement,
    ) -> Result<(), Error> {
        let lease = &self.lease;
        let now = clock.now()?;
        let rows = match &self.source {
            Source::Inbox { message_token, .. } => {
                let reason = match action {
                    Settlement::Complete => None,
                    Settlement::Discard(reason) => Some(reason),
                    Settlement::Continue => return Err(Error::InvalidData),
                };
                tx.prepare_cached(INBOX_COMPLETE)?.execute(params![
                    lease.id,
                    lease.token,
                    now,
                    reason,
                    message_token,
                    lease.ordering_key
                ])?
            }
            Source::Pending { .. } => self.settle_pending(tx, now, action)?,
            Source::InvalidPending => return Err(Error::InvalidData),
        };
        owned(rows)?;
        lease.unlock(tx, clock.now()?)
    }
}

impl Claim {
    fn settle_pending(
        &self,
        tx: &Transaction<'_>,
        now: i64,
        action: Settlement,
    ) -> Result<usize, Error> {
        let Source::Pending { scope_id, item } = &self.source else {
            return Err(Error::Identity);
        };
        let lease = &self.lease;
        match action {
            Settlement::Complete => Ok(tx.execute(
                PENDING_COMPLETE,
                params![lease.id, lease.token, now, scope_id, item.message_id],
            )?),
            Settlement::Continue if item.batch_questions.len() > 1 => {
                let mut remaining = item.clone();
                remaining.batch_questions.remove(0);
                remaining.chain_step = remaining.chain_step.saturating_add(1);
                let payload = serde_json::to_string(&remaining).map_err(|_| Error::InvalidData)?;
                Ok(tx.execute(
                    CONTINUE,
                    params![
                        lease.id,
                        lease.token,
                        now,
                        payload,
                        Uuid::new_v4().to_string(),
                        scope_id,
                        item.message_id
                    ],
                )?)
            }
            _ => Err(Error::InvalidData),
        }
    }
}

#[derive(Clone, Copy)]
struct Expiry {
    now: i64,
    until: i64,
}

impl Lease {
    fn quarantine(
        &self,
        tx: &Transaction<'_>,
        reason: &str,
        expiry: Expiry,
    ) -> Result<usize, Error> {
        let Expiry { now, until } = expiry;
        Ok(match self.lane {
            Lane::Inbox => tx.execute(INBOX_REVIEW, params![self.id, self.token, now, reason])?,
            Lane::Pending => tx.execute(
                PENDING_DEAD,
                params![self.id, self.token, now, reason, until],
            )?,
        })
    }

    fn check(&self, tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
        let live: bool = tx
            .prepare_cached(SCOPE_OWNED)?
            .query_row(params![self.ordering_key, self.token, now], |row| {
                row.get(0)
            })?;
        if live { Ok(()) } else { Err(Error::Fenced) }
    }

    fn lock(&self, tx: &Transaction<'_>, now: i64, until: i64) -> Result<(), Error> {
        owned(tx.prepare_cached(ACQUIRE)?.execute(params![
            self.ordering_key,
            self.token,
            until,
            now
        ])?)
    }

    fn unlock(&self, tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
        owned(
            tx.prepare_cached(RELEASE)?
                .execute(params![self.ordering_key, self.token, now])?,
        )
    }
}

pub(super) fn enqueue(
    tx: &Transaction<'_>,
    item: &Pending,
    limits: QueueLimits,
    now: i64,
) -> Result<Admission, Error> {
    item.validate()?;
    let scope_id = scope::Scope::new(&item.room_id, item.thread_id.as_deref())
        .map_err(|_| Error::Identity)?
        .id();
    let expires = deadline(now, limits.ttl)?;
    tx.execute(REMOVE_EXPIRED, params![scope_id, now])?;
    let (count, duplicates): (u32, u32) =
        tx.query_row(CAPACITY, params![scope_id, item.user_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    if duplicates > 0 {
        return Ok(Admission::Duplicate);
    }
    if count >= limits.capacity.get() {
        return Ok(Admission::Full);
    }
    let payload = serde_json::to_string(item).map_err(|_| Error::InvalidData)?;
    let id = tx.query_row(
        INSERT,
        params![scope_id, item.user_id, payload, now, expires],
        |row| row.get(0),
    )?;
    if limits.lifetime == Lifetime::Queue {
        tx.execute(REFRESH, params![scope_id, expires])?;
    }
    Ok(Admission::Queued(id))
}

fn claim_head(
    tx: &Transaction<'_>,
    clock: &Clock,
    duration: Duration,
) -> Result<Option<Claim>, Error> {
    let now = clock.now()?;
    let until = deadline(now, duration)?;
    let token = Uuid::new_v4().to_string();
    let row = tx
        .prepare_cached(INBOX_CLAIM)?
        .query_row(params![now, token, until], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .optional()?;
    let Some((id, ordering_key, message_token, body, attempts, model_started)) = row else {
        return Ok(None);
    };
    let lease = Lease {
        id,
        token,
        ordering_key,
        attempts,
        model_started,
        lane: Lane::Inbox,
    };
    lease.lock(tx, now, until)?;
    Ok(Some(Claim {
        source: Source::Inbox {
            message_token,
            body,
        },
        lease,
    }))
}

impl Store {
    pub async fn claim_inbox(&self, duration: Duration) -> Result<Option<Claim>, Error> {
        self.write(Priority::Normal, move |tx, clock| {
            claim_head(tx, clock, duration)
        })
        .await
    }

    pub(crate) async fn claim_heads(
        &self,
        duration: Duration,
        limit: usize,
        stop: tokio_util::sync::CancellationToken,
    ) -> Result<Vec<Claim>, Error> {
        self.write(Priority::Normal, move |tx, clock| {
            let mut claims = Vec::new();
            while claims.len() < limit
                && !stop.is_cancelled()
                && let Some(claim) = claim_head(tx, clock, duration)?
            {
                claims.push(claim);
            }
            Ok(claims)
        })
        .await
    }

    pub async fn claim_pending(
        &self,
        scope_id: &str,
        duration: Duration,
    ) -> Result<Option<Claim>, Error> {
        let scope_id = scope_id.to_owned();
        let row = self
            .write(Priority::Normal, move |tx, clock| {
                let now = clock.now()?;
                let until = deadline(now, duration)?;
                let token = Uuid::new_v4().to_string();
                let ordering_key = scope::token(&scope_id);
                tx.execute(REMOVE_EXPIRED, params![scope_id, now])?;
                let candidate = tx
                    .query_row(
                        PENDING_CLAIM,
                        params![scope_id, now, token, until, ordering_key],
                        |r| {
                            Ok((
                                r.get(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get(3)?,
                                r.get(4)?,
                            ))
                        },
                    )
                    .optional()?;
                let Some((id, user, payload, attempts, model_started)) = candidate else {
                    return Ok(None);
                };
                let lease = Lease {
                    id,
                    token,
                    ordering_key,
                    attempts,
                    model_started,
                    lane: Lane::Pending,
                };
                lease.lock(tx, now, until)?;
                Ok(Some((lease, scope_id, user, payload)))
            })
            .await?;
        let Some((lease, scope_id, user, payload)) = row else {
            return Ok(None);
        };
        let source = match Pending::decode(&scope_id, user, &payload) {
            Ok(item) => Source::Pending { scope_id, item },
            Err(Error::InvalidData | Error::Identity) => Source::InvalidPending,
            Err(error) => return Err(error),
        };
        Ok(Some(Claim { source, lease }))
    }

    pub async fn due_scopes(&self, after: &str, limit: u32) -> Result<Vec<String>, Error> {
        let clock = self.clock.clone();
        let after = after.to_owned();
        self.db
            .read(move |conn| {
                let mut query = conn.prepare_cached(PENDING_DUE)?;
                let rows =
                    query.query_map(params![after, clock.now()?, limit], |row| row.get(0))?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    pub(crate) async fn waiting(
        &self,
        claim: &Claim,
        turn: &Turn,
        text: String,
    ) -> Result<(), Error> {
        let lease = claim.lease.clone();
        let mut replies = outbox::prepare(turn, &[Reply::Waiting(text)])?;
        let reply = replies.pop().ok_or(Error::InvalidData)?;
        let id = turn.message_id.clone();
        let room = turn.scope.room().to_owned();
        let state = self
            .write(Priority::High, move |tx, clock| {
                let now = clock.now()?;
                lease.check(tx, now)?;
                let state = outbox::insert(
                    tx,
                    outbox::Source {
                        id: &id,
                        room: &room,
                    },
                    &reply,
                    outbox::Window::new(now)?,
                )?;
                lease.check(tx, clock.now()?)?;
                Ok(state)
            })
            .await?;
        self.activity.outbox.totals.record_admission(state);
        self.activity.reply_ready.notify_one();
        Ok(())
    }

    pub(crate) async fn begin_model(&self, claim: &Claim) -> Result<(), Error> {
        let lease = claim.lease.clone();
        self.write(Priority::High, move |tx, clock| {
            let now = clock.now()?;
            lease.check(tx, now)?;
            let sql = match lease.lane {
                Lane::Inbox => INBOX_BEGIN,
                Lane::Pending => PENDING_BEGIN,
            };
            owned(tx.execute(sql, params![lease.id, lease.token, now])?)
        })
        .await
    }

    pub(crate) async fn check_review_lease(&self, claim: &Claim) -> Result<(), Error> {
        let lease = claim.lease.clone();
        self.write(Priority::High, move |tx, clock| {
            let now = clock.now()?;
            lease.check(tx, now)?;
            let sql = match lease.lane {
                Lane::Inbox => include_str!("queries/inbox_model_owned.sql"),
                Lane::Pending => include_str!("queries/pending_model_owned.sql"),
            };
            let active: bool =
                tx.prepare_cached(sql)?
                    .exists(params![lease.id, lease.token, now])?;
            if active { Ok(()) } else { Err(Error::Fenced) }
        })
        .await
    }

    pub async fn renew(&self, claim: &Claim, duration: Duration) -> Result<(), Error> {
        let lease = claim.lease.clone();
        self.write(Priority::High, move |tx, clock| {
            let now = clock.now()?;
            let until = deadline(now, duration)?;
            let sql = match lease.lane {
                Lane::Inbox => INBOX_RENEW,
                Lane::Pending => PENDING_RENEW,
            };
            owned(tx.execute(sql, params![lease.id, lease.token, now, until])?)?;
            owned(tx.execute(RENEW, params![lease.ordering_key, lease.token, now, until])?)
        })
        .await
    }

    pub async fn fail(
        &self,
        claim: Claim,
        reason: Failure,
        policy: FailurePolicy,
    ) -> Result<(), Error> {
        let FailurePolicy {
            timeout,
            dead_retention,
        } = policy;
        let lease = claim.lease;
        self.write_with(super::settlement(timeout)?, move |tx, clock| {
            let now = clock.now()?;
            let rows = match (lease.lane, reason) {
                (lane, Failure::RetryAfter(delay)) => {
                    let sql = match lane {
                        Lane::Inbox => INBOX_RELEASE,
                        Lane::Pending => PENDING_RENEW,
                    };
                    tx.execute(
                        sql,
                        params![lease.id, lease.token, now, deadline(now, delay)?],
                    )?
                }
                (_, terminal) => {
                    let reason = match terminal {
                        Failure::CallbackTimeout => "callback_timeout_uncertain",
                        Failure::InconsistentIdentity => "inconsistent_identity",
                        Failure::Exhausted => "attempts_exhausted_uncertain",
                        Failure::RetryAfter(_) => unreachable!("retry handled separately"),
                    };
                    let until = deadline(now, dead_retention)?;
                    lease.quarantine(tx, reason, Expiry { now, until })?
                }
            };
            owned(rows)?;
            lease.unlock(tx, clock.now()?)
        })
        .await
    }
}

const INBOX_DEFER: &str = include_str!("queries/inbox_defer.sql");
const SCOPE_OWNED: &str = include_str!("queries/scope_owned.sql");

impl Store {
    pub(super) async fn defer_inbox(&self, claim: &Claim) -> Result<(), Error> {
        if !matches!(claim.source, Source::Inbox { .. }) {
            return Err(Error::Identity);
        }
        let lease = claim.lease.clone();
        self.write(Priority::High, move |tx, clock| {
            let now = clock.now()?;
            owned(tx.execute(
                INBOX_DEFER,
                params![
                    lease.id,
                    lease.token,
                    now,
                    deadline(now, Duration::from_secs(1))?
                ],
            )?)?;
            lease.unlock(tx, clock.now()?)
        })
        .await
    }
}

impl Claim {
    pub(super) fn check(&self, tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
        self.lease.check(tx, now)
    }

    pub(crate) const fn pending_id(&self) -> Option<i64> {
        match self.source {
            Source::Inbox { .. } => None,
            Source::Pending { .. } | Source::InvalidPending => Some(self.lease.id),
        }
    }
}
