use std::time::Duration;

use sqlitedb::Priority;
use sqlitedb::rusqlite::{Transaction, params};
use uuid::Uuid;

use super::{Claim, Clock, Error, Lease, Source, Store, deadline};

const INBOX_HEADS: &str = include_str!("../queries/inbox_heads.sql");
const INBOX_CLAIM: &str = include_str!("../queries/inbox_claim.sql");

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
    let (id, ordering_key, message_token, body, attempts, model_started, received_at) = tx
        .prepare_cached(INBOX_CLAIM)?
        .query_row(params![now, token, until, id], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get_ref(3)?.as_str().ok().map(str::to_owned),
                u32::try_from(r.get::<_, i64>(4)?).ok(),
                r.get(5)?,
                r.get(6)?,
            ))
        })?;
    let lease = Lease {
        id,
        token,
        ordering_key,
        attempts,
        model_started,
    };
    lease.lock(tx, now, until)?;
    Ok(Claim {
        source: body.map_or(Source::InvalidRow, |body| Source::Inbox {
            message_token,
            body,
        }),
        received_at,
        lease,
    })
}

impl Store {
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
}
