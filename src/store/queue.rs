use std::time::Duration;

use sqlitedb::Priority;
use sqlitedb::rusqlite::{Transaction, params};

use super::{
    clock::{Clock, deadline},
    connection::Store,
    error::Error,
    outbox,
};
use crate::turn::{Reply, Turn};

mod claim;

const BEGIN_MODEL: &str = include_str!("queries/inbox_begin_model.sql");
const MODEL_OWNED: &str = include_str!("queries/inbox_model_owned.sql");
const INBOX_RENEW: &str = include_str!("queries/inbox_renew.sql");
const INBOX_COMPLETE: &str = include_str!("queries/inbox_complete.sql");
const INBOX_RELEASE: &str = include_str!("queries/inbox_release.sql");
const INBOX_REVIEW: &str = include_str!("queries/inbox_review.sql");
const SCOPE_OWNED: &str = include_str!("queries/scope_owned.sql");
const ACQUIRE: &str = include_str!("queries/scope_acquire.sql");
const RENEW: &str = include_str!("queries/scope_renew.sql");
const RELEASE: &str = include_str!("queries/scope_release.sql");

pub(super) enum Source {
    Inbox { message_token: String, body: String },
    InvalidRow,
}

pub struct Claim {
    pub(super) source: Source,
    pub(super) received_at: i64,
    lease: Lease,
}

#[derive(Clone)]
struct Lease {
    id: i64,
    token: String,
    ordering_key: String,
    attempts: Option<u32>,
    model_started: bool,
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

impl Claim {
    pub(super) fn conflict(
        &self,
        tx: &Transaction<'_>,
        clock: &Clock,
        conflict: Conflict,
    ) -> Result<(), Error> {
        let reason = match conflict {
            Conflict::Identity => "inconsistent_identity",
            Conflict::Payload => "completion_payload_conflict",
        };
        self.lease.quarantine(tx, reason, clock.now()?)?;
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

    pub(super) fn check(&self, tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
        self.lease.check(tx, now)
    }

    pub(super) fn settle(
        &self,
        tx: &Transaction<'_>,
        clock: &Clock,
        action: Settlement,
    ) -> Result<(), Error> {
        let Source::Inbox { message_token, .. } = &self.source else {
            return Err(Error::InvalidData);
        };
        let lease = &self.lease;
        let reason = match action {
            Settlement::Complete => None,
            Settlement::Discard(reason) => Some(reason),
        };
        owned(tx.prepare_cached(INBOX_COMPLETE)?.execute(params![
            lease.id,
            lease.token,
            clock.now()?,
            reason,
            message_token,
            lease.ordering_key
        ])?)?;
        lease.unlock(tx, clock.now()?)
    }
}

impl Lease {
    fn has_model_reservation(&self, tx: &Transaction<'_>, now: i64) -> Result<bool, Error> {
        Ok(tx
            .prepare_cached(MODEL_OWNED)?
            .exists(params![self.id, self.token, now])?)
    }

    fn quarantine(&self, tx: &Transaction<'_>, reason: &str, now: i64) -> Result<(), Error> {
        owned(tx.execute(INBOX_REVIEW, params![self.id, self.token, now, reason])?)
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
        notice: String,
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
            owned(tx.execute(BEGIN_MODEL, params![lease.id, lease.token, now])?)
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
            owned(tx.execute(INBOX_RENEW, params![lease.id, lease.token, now, until])?)?;
            owned(tx.execute(RENEW, params![lease.ordering_key, lease.token, now, until])?)
        })
        .await
    }

    pub(crate) async fn quarantine_conflict(
        &self,
        claim: Claim,
        timeout: Duration,
    ) -> Result<(), Error> {
        self.write_with(super::connection::settlement(timeout)?, move |tx, clock| {
            claim.conflict(tx, clock, Conflict::Payload)
        })
        .await
    }

    pub async fn fail(
        &self,
        claim: Claim,
        failure: Failure,
        timeout: Duration,
    ) -> Result<(), Error> {
        let lease = claim.lease;
        self.write_with(super::connection::settlement(timeout)?, move |tx, clock| {
            let now = clock.now()?;
            let failure = if matches!(failure, Failure::RetryAfter(_) | Failure::Exhausted)
                && lease.has_model_reservation(tx, now)?
            {
                Failure::CallbackTimeout
            } else {
                failure
            };
            match failure {
                Failure::RetryAfter(delay) => owned(tx.execute(
                    INBOX_RELEASE,
                    params![lease.id, lease.token, now, deadline(now, delay)?],
                )?)?,
                Failure::CallbackTimeout => {
                    lease.quarantine(tx, "callback_timeout_uncertain", now)?;
                }
                Failure::InconsistentIdentity => {
                    lease.quarantine(tx, "inconsistent_identity", now)?;
                }
                Failure::Exhausted => {
                    lease.quarantine(tx, "attempts_exhausted_uncertain", now)?;
                }
            }
            lease.unlock(tx, clock.now()?)
        })
        .await
    }
}
