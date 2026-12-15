use sqlitedb::rusqlite::{Transaction, params};

use super::{Error, Lifetime, Pending, QueueLimits, REMOVE_EXPIRED, deadline};
use crate::scope::Scope;
use crate::turn::{Questions, Turn};

const CAPACITY: &str = include_str!("../queries/pending_capacity.sql");
const INSERT: &str = include_str!("../queries/pending_insert.sql");
const REFRESH: &str = include_str!("../queries/pending_refresh.sql");

#[derive(Debug, PartialEq, Eq)]
pub enum Admission {
    Queued(i64),
    Duplicate,
    Full,
}

pub struct Submission {
    scope_id: String,
    user_id: String,
    payload: String,
}

impl Submission {
    pub fn chain(turn: &Turn, questions: Questions) -> Result<Self, Error> {
        Pending {
            user_id: turn.user_id.clone(),
            content: String::new(),
            room_id: turn.scope.room().to_owned(),
            message_id: turn.message_id.clone(),
            thread_id: turn.scope.thread().map(str::to_owned),
            sender: turn.sender.clone(),
            is_chain_batch: true,
            batch_questions: std::iter::once(questions.first)
                .chain(questions.rest)
                .collect(),
            chain_condition: questions.condition,
            chain_step: 0,
        }
        .try_into()
    }
}

impl TryFrom<Pending> for Submission {
    type Error = Error;

    fn try_from(item: Pending) -> Result<Self, Error> {
        item.validate()?;
        let scope_id = Scope::new(&item.room_id, item.thread_id.as_deref())
            .map_err(|_| Error::Identity)?
            .id();
        let payload = serde_json::to_string(&item).map_err(|_| Error::InvalidData)?;
        Ok(Self {
            scope_id,
            user_id: item.user_id,
            payload,
        })
    }
}

pub fn enqueue(
    tx: &Transaction<'_>,
    item: &Submission,
    limits: QueueLimits,
    now: i64,
) -> Result<Admission, Error> {
    let scope_id = &item.scope_id;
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
    let id = tx.query_row(
        INSERT,
        params![scope_id, item.user_id, item.payload, now, expires],
        |row| row.get(0),
    )?;
    if limits.lifetime == Lifetime::Queue {
        tx.execute(REFRESH, params![scope_id, expires])?;
    }
    Ok(Admission::Queued(id))
}
