use std::collections::HashSet;

use sqlitedb::rusqlite::{Transaction, params, types::ValueRef};

use super::{Error, FailurePolicy, Store, deadline, queue, settlement};
use crate::scope;

#[derive(Clone, Copy)]
pub(super) enum Head<'a> {
    Ready { scope: &'a str, enqueued: i64 },
    Invalid { id: i64, raw: &'a [u8] },
}

struct InvalidScope {
    id: i64,
    raw: Vec<u8>,
}

#[derive(Default)]
struct Page {
    ready: Vec<String>,
    invalid: Vec<InvalidScope>,
}

impl Page {
    fn push(&mut self, head: Head<'_>, limit: usize) -> bool {
        match head {
            Head::Ready { scope, .. } => self.ready.push(scope.to_owned()),
            Head::Invalid { id, raw } if self.invalid.len() < limit => {
                self.invalid.push(InvalidScope {
                    id,
                    raw: raw.to_vec(),
                });
            }
            Head::Invalid { .. } => {}
        }
        self.ready.len() < limit
    }
}

pub(super) fn visit(
    tx: &Transaction<'_>,
    now: i64,
    after: &str,
    mut take: impl FnMut(Head<'_>) -> bool,
) -> Result<(), Error> {
    let busy = tx
        .prepare_cached(include_str!("queries/active_scopes.sql"))?
        .query_map([now], |row| row.get(0))?
        .collect::<Result<HashSet<Vec<u8>>, _>>()?;
    let mut query = tx.prepare_cached(include_str!("queries/pending_due.sql"))?;
    let mut rows = query.query(params![after, now])?;
    while let Some(row) = rows.next()? {
        let ValueRef::Text(raw) = row.get_ref(0)? else {
            return Err(Error::InvalidData);
        };
        let head = match std::str::from_utf8(raw) {
            Ok(scope) if !busy.is_empty() && busy.contains(scope::token(scope).as_bytes()) => {
                continue;
            }
            Ok(scope) => Head::Ready {
                scope,
                enqueued: row.get(1)?,
            },
            Err(_) => Head::Invalid {
                id: row.get(2)?,
                raw,
            },
        };
        if !take(head) {
            break;
        }
    }
    Ok(())
}

impl Store {
    async fn due_page(&self, after: &str, limit: u32) -> Result<Page, Error> {
        if limit == 0 {
            return Ok(Page::default());
        }
        let clock = self.clock.clone();
        let after = after.to_owned();
        let limit = limit as usize;
        self.db
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let mut page = Page::default();
                visit(&tx, clock.now()?, &after, |head| page.push(head, limit))?;
                tx.commit()?;
                Ok(page)
            })
            .await
    }

    pub async fn due_scopes(&self, after: &str, limit: u32) -> Result<Vec<String>, Error> {
        Ok(self.due_page(after, limit).await?.ready)
    }

    pub(crate) async fn dispatchable_scopes(
        &self,
        after: &str,
        limit: u32,
        policy: FailurePolicy,
    ) -> Result<Vec<String>, Error> {
        let Page { ready, invalid } = self.due_page(after, limit).await?;
        if invalid.is_empty() {
            return Ok(ready);
        }
        self.write_with(settlement(policy.timeout)?, move |tx, clock| {
            let now = clock.now()?;
            let expires = deadline(now, policy.dead_retention)?;
            let mut isolate =
                tx.prepare_cached(include_str!("queries/pending_invalid_scope.sql"))?;
            for InvalidScope { id, raw } in invalid {
                isolate.execute(params![id, raw, now, expires, queue::MODEL_UNCERTAIN])?;
            }
            Ok(())
        })
        .await?;
        Ok(ready)
    }
}
