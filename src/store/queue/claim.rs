use std::time::Duration;

use sqlitedb::Priority;
use sqlitedb::rusqlite::{self, OptionalExtension, Transaction, params};
use uuid::Uuid;

use super::{Claim, Clock, Error, Lane, Lease, Pending, REMOVE_EXPIRED, Source, Store, deadline};
use crate::scope;

const INBOX_HEADS: &str = include_str!("../queries/inbox_heads.sql");
const INBOX_CLAIM: &str = include_str!("../queries/inbox_claim.sql");
const PENDING_CLAIM: &str = include_str!("../queries/pending_claim.sql");

fn inbox_heads(tx: &Transaction<'_>, now: i64, limit: usize) -> Result<Vec<i64>, Error> {
    let limit = i64::try_from(limit).map_err(|_| Error::InvalidData)?;
    Ok(tx
        .prepare_cached(INBOX_HEADS)?
        .query_map(params![now, limit], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

fn claim_head(
    tx: &Transaction<'_>,
    clock: &Clock,
    duration: Duration,
    id: i64,
) -> Result<Claim, Error> {
    let now = clock.now()?;
    let until = deadline(now, duration)?;
    let token = Uuid::new_v4().to_string();
    let (id, ordering_key, message_token, body, attempts, model_started, received_at, legacy_if) =
        tx.prepare_cached(INBOX_CLAIM)?
            .query_row(params![now, token, until, id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    text(r, 3)?,
                    u32::try_from(r.get::<_, i64>(4)?).ok(),
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            })?;
    let lease = Lease {
        id,
        token,
        ordering_key,
        attempts,
        model_started,
        lane: Lane::Inbox,
    };
    lease.lock(tx, now, until)?;
    Ok(Claim {
        admitted_at: received_at,
        source: match body {
            Some(body) => Source::Inbox {
                message_token,
                body,
                legacy_if,
            },
            None => Source::InvalidRow,
        },
        lease,
    })
}

impl Store {
    pub async fn claim_inbox(&self, duration: Duration) -> Result<Option<Claim>, Error> {
        self.write(Priority::Normal, move |tx, clock| {
            inbox_heads(tx, clock.now()?, 1)?
                .first()
                .map(|&id| claim_head(tx, clock, duration, id))
                .transpose()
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
            if limit == 0 || stop.is_cancelled() {
                return Ok(Vec::new());
            }
            let ids = inbox_heads(tx, clock.now()?, limit)?;
            ids.into_iter()
                .take_while(|_| !stop.is_cancelled())
                .map(|id| claim_head(tx, clock, duration, id))
                .collect()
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
                let Some(head) = tx
                    .prepare_cached(PENDING_CLAIM)?
                    .query_row(
                        params![scope_id, now, token, until, ordering_key],
                        PendingHead::read,
                    )
                    .optional()?
                else {
                    return Ok(None);
                };
                let lease = Lease {
                    id: head.id,
                    token,
                    ordering_key,
                    attempts: head.attempts,
                    model_started: head.model_started,
                    lane: Lane::Pending,
                };
                lease.lock(tx, now, until)?;
                Ok(Some((lease, scope_id, head)))
            })
            .await?;
        row.map(|(lease, scope_id, head)| head.decode(scope_id, lease))
            .transpose()
    }
}

fn text(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<Option<String>> {
    Ok(row.get_ref(column)?.as_str().ok().map(str::to_owned))
}

struct PendingHead {
    id: i64,
    user: Option<String>,
    payload: Option<String>,
    attempts: Option<u32>,
    model_started: bool,
    enqueued_at: i64,
}

impl PendingHead {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            user: text(row, 1)?,
            payload: text(row, 2)?,
            attempts: u32::try_from(row.get::<_, i64>(3)?).ok(),
            model_started: row.get(4)?,
            enqueued_at: row.get(5)?,
        })
    }

    fn decode(self, scope_id: String, lease: Lease) -> Result<Claim, Error> {
        let decoded = self
            .user
            .zip(self.payload)
            .ok_or(Error::InvalidData)
            .and_then(|(user, payload)| Pending::decode(&scope_id, user, &payload));
        let source = match decoded {
            Ok(item) => Source::Pending { scope_id, item },
            Err(Error::InvalidData | Error::Identity) => Source::InvalidRow,
            Err(error) => return Err(error),
        };
        Ok(Claim {
            source,
            admitted_at: self.enqueued_at,
            lease,
        })
    }
}

impl Claim {
    pub(in crate::store) fn received_at(&self, tx: &Transaction<'_>) -> Result<i64, Error> {
        let Source::Pending { item, .. } = &self.source else {
            return Ok(self.admitted_at);
        };
        if !item.is_chain_batch || item.sender.is_none() {
            return Ok(self.admitted_at);
        }
        Ok(tx
            .prepare_cached(include_str!("../queries/chain_received_at.sql"))?
            .query_row(
                params![
                    scope::token(&item.message_id),
                    self.ordering_key(),
                    self.admitted_at
                ],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(self.admitted_at))
    }
}
