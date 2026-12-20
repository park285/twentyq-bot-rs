use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlitedb::Priority;
use sqlitedb::rusqlite::{Transaction, params};
use uuid::Uuid;

use super::{Clock, Error, Store, deadline, outbox};
use crate::command::Condition;
use crate::scope;
use crate::turn::{Reply, Turn};

mod admission;
mod claim;
pub(super) use admission::{Admission, Submission, enqueue};

const INBOX_BEGIN: &str = include_str!("queries/inbox_begin_model.sql");
const PENDING_BEGIN: &str = include_str!("queries/pending_begin_model.sql");
const INBOX_RENEW: &str = include_str!("queries/inbox_renew.sql");
const INBOX_COMPLETE: &str = include_str!("queries/inbox_complete.sql");
const INBOX_RELEASE: &str = include_str!("queries/inbox_release.sql");
const INBOX_REVIEW: &str = include_str!("queries/inbox_review.sql");
const ACQUIRE: &str = include_str!("queries/scope_acquire.sql");
const RENEW: &str = include_str!("queries/scope_renew.sql");
const RELEASE: &str = include_str!("queries/scope_release.sql");
const REMOVE_EXPIRED: &str = include_str!("queries/pending_remove_expired.sql");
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
        if self.is_chain_batch {
            let remaining = u32::try_from(self.batch_questions.len().saturating_sub(1))
                .map_err(|_| Error::InvalidData)?;
            outbox::chain_base(
                self.chain_step
                    .checked_add(remaining)
                    .ok_or(Error::InvalidData)?,
            )?;
        }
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
    Inbox {
        message_token: String,
        body: String,
        legacy_if: bool,
    },
    Pending {
        scope_id: String,
        item: Pending,
    },
    InvalidRow,
}

pub struct Claim {
    pub(super) source: Source,
    admitted_at: i64,
    lease: Lease,
}

#[derive(Clone)]
struct Lease {
    id: i64,
    token: String,
    ordering_key: String,
    attempts: Option<u32>,
    model_started: bool,
    lane: Lane,
}

#[derive(Clone, Copy)]
enum Lane {
    Inbox,
    Pending,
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

#[derive(Clone, Copy)]
pub(super) enum Conflict {
    Identity,
    Payload,
}

#[derive(Clone, Copy)]
pub(super) struct Review {
    pub reason: Conflict,
    pub retention: Duration,
}

pub(super) const MODEL_UNCERTAIN: &str = "callback_timeout_uncertain";

pub(super) fn cancel_pending(
    tx: &Transaction<'_>,
    id: &str,
    now: i64,
    retention: Duration,
) -> Result<(), Error> {
    tx.execute(
        include_str!("queries/review_interrupted.sql"),
        params![id, now, MODEL_UNCERTAIN, deadline(now, retention)?],
    )?;
    tx.execute(include_str!("queries/clear_pending.sql"), [id])?;
    Ok(())
}

impl Claim {
    pub(super) fn conflict(
        &self,
        tx: &Transaction<'_>,
        clock: &Clock,
        review: Review,
    ) -> Result<(), Error> {
        let now = clock.now()?;
        let expiry = Expiry {
            now,
            until: deadline(now, review.retention)?,
        };
        let reason = match review.reason {
            Conflict::Identity => "inconsistent_identity",
            Conflict::Payload => "completion_payload_conflict",
        };
        owned(self.lease.quarantine(tx, reason, expiry)?)?;
        self.lease.unlock(tx, clock.now()?)
    }

    pub(crate) const fn model_started(&self) -> bool {
        self.lease.model_started
    }

    pub const fn attempts(&self) -> u32 {
        match self.lease.attempts {
            Some(n) => n,
            None => u32::MAX,
        }
    }

    pub(crate) const fn exhausted(&self, limit: u32) -> bool {
        match self.lease.attempts {
            Some(n) => n > limit,
            None => true,
        }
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
            Source::InvalidRow => return Err(Error::InvalidData),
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
                remaining.chain_step = remaining
                    .chain_step
                    .checked_add(1)
                    .ok_or(Error::InvalidData)?;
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
    fn has_model_reservation(&self, tx: &Transaction<'_>, now: i64) -> Result<bool, Error> {
        let sql = match self.lane {
            Lane::Inbox => include_str!("queries/inbox_model_owned.sql"),
            Lane::Pending => include_str!("queries/pending_model_owned.sql"),
        };
        Ok(tx
            .prepare_cached(sql)?
            .exists(params![self.id, self.token, now])?)
    }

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

impl Store {
    pub(crate) async fn waiting(
        &self,
        claim: &Claim,
        turn: &Turn,
        notice: crate::turn::WaitingNotice,
    ) -> Result<(), Error> {
        let lease = claim.lease.clone();
        let mut replies = outbox::prepare(turn, &[Reply::Waiting(notice)])?;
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
            let active = lease.has_model_reservation(tx, now)?;
            if active { Ok(()) } else { Err(Error::Fenced) }
        })
        .await
    }

    pub async fn renew(&self, claim: &Claim, duration: Duration) -> Result<(), Error> {
        self.renew_until(claim, duration, None).await
    }

    pub(crate) async fn renew_until(
        &self,
        claim: &Claim,
        duration: Duration,
        by: Option<tokio::time::Instant>,
    ) -> Result<(), Error> {
        let lease = claim.lease.clone();
        let options = sqlitedb::WriteOptions {
            priority: Priority::High,
            deadline: by,
        };
        self.write_with(options, move |tx, clock| {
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

    pub(crate) async fn quarantine_conflict(
        &self,
        claim: Claim,
        policy: FailurePolicy,
    ) -> Result<(), Error> {
        self.write_with(super::settlement(policy.timeout)?, move |tx, clock| {
            claim.conflict(
                tx,
                clock,
                Review {
                    reason: Conflict::Payload,
                    retention: policy.dead_retention,
                },
            )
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
            let reason = if matches!(reason, Failure::RetryAfter(_) | Failure::Exhausted)
                && lease.has_model_reservation(tx, now)?
            {
                Failure::CallbackTimeout
            } else {
                reason
            };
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
                        Failure::CallbackTimeout => MODEL_UNCERTAIN,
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
        match self.lease.lane {
            Lane::Inbox => None,
            Lane::Pending => Some(self.lease.id),
        }
    }
}
