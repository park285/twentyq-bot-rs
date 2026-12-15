use base64ct::{Base64, Encoding};
use serde::{Deserialize, Serialize};
use sqlitedb::rusqlite::{self, Row, Transaction, params};
use workercontract::AdmissionResult;

use super::{Error, deadline};
use crate::scope::digest;
use crate::turn::{Lane, Reply, Turn};

const INSERT: &str = include_str!("queries/admit_reply.sql");
const FIND: &str = include_str!("queries/find_reply.sql");
const DIVERGENCE: &str = include_str!("queries/mark_reply_divergence.sql");

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Payload {
    pub chat_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Fallback>,
}

impl Payload {
    pub(super) fn verified(raw: &str, room: &str, hash: &str) -> Result<Self, Error> {
        let value: serde_json::Value = jsonv::from_str(raw).map_err(|_| Error::InvalidData)?;
        let payload: Self =
            serde_json::from_value(value.clone()).map_err(|_| Error::InvalidData)?;
        let serialized = serde_json::to_string(&payload).map_err(|_| Error::InvalidData)?;
        if payload.chat_id != room
            || payload.chat_id.trim().is_empty()
            || payload
                .thread_id
                .as_ref()
                .is_some_and(|s| s.trim().is_empty() || s.trim() != s)
            || !super::fingerprint::matches_hash(&serialized, hash)
            || serde_json::to_value(&payload).map_err(|_| Error::InvalidData)? != value
        {
            return Err(Error::InvalidData);
        }
        Ok(payload)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Fallback {
    #[serde(rename = "fallbackText")]
    pub text: String,
    #[serde(rename = "fallbackPhase")]
    pub phase: String,
    #[serde(rename = "fallbackClientRequestId")]
    pub client_request_id: String,
    #[serde(rename = "fallbackPayload")]
    pub payload: Box<Payload>,
    #[serde(rename = "fallbackPayloadHash")]
    pub payload_hash: String,
}

pub(super) struct Staged {
    pub phase: String,
    pub ordinal: u32,
    pub request_id: String,
    pub payload: String,
    pub hash: String,
}

pub(super) fn request_id(message_id: &str, phase: &str, ordinal: u32, chunk: u32) -> String {
    let mut id = format!("twentyq:v1:{message_id}:{phase}:{ordinal}");
    if chunk != 0 {
        id = format!("{id}:c{chunk}");
    }
    if iris_client::validate_client_request_id(&id).is_err() {
        return format!("twentyq:v1:h:{}", digest(id.as_bytes()));
    }
    id
}

pub(super) fn generation(base: &str, stored: &str) -> Option<u32> {
    if base == stored {
        return Some(0);
    }
    (1..=iris_client::REPLY_REISSUE_MAX_GENERATIONS)
        .find(|&n| iris_client::reissued_client_request_id(base, n).is_ok_and(|id| id == stored))
}

pub(super) struct History {
    pub request_id: String,
    pub hash: String,
    pub attempts: u32,
    pub first: Option<i64>,
    pub expires: i64,
    created: i64,
    updated: i64,
    state: String,
}

impl History {
    pub(super) fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            request_id: row.get("client_request_id")?,
            hash: row.get("payload_hash")?,
            attempts: row.get("attempts")?,
            first: row.get("first_attempt_at")?,
            expires: row.get("expires_at")?,
            created: row.get("created_at")?,
            updated: row.get("updated_at")?,
            state: row.get("status")?,
        })
    }

    pub(super) fn uncertain(&self) -> bool {
        matches!(self.state.as_str(), "submitting" | "outcome_unknown")
    }

    fn active(&self) -> bool {
        self.uncertain() || matches!(self.state.as_str(), "pending" | "retryable_pre_dispatch")
    }

    pub(super) fn generation(&self, base: &str) -> Option<u32> {
        if self.active() {
            self.attempts.checked_add(1)?;
        }
        if self.first.is_some_and(|time| {
            deadline(time, iris_client::REPLY_AUTOMATIC_REPLAY_HORIZON).is_err()
        }) || (self.uncertain() && self.first.is_none())
        {
            return None;
        }
        let n = generation(base, &self.request_id)?;
        if n == 0 {
            return Some(n);
        }
        let first = self.first?;
        if !(self.created..=self.updated).contains(&first) || first >= self.expires {
            return None;
        }
        let plausible = match self.state.as_str() {
            "pending" => false,
            "retryable_pre_dispatch" | "dead" => self.attempts >= n,
            _ => self.attempts > n,
        };
        plausible.then_some(n)
    }

    fn check_live(&self, room: &str, body: Option<&str>, cursor: u32) -> Result<(), Error> {
        if self.state == "manual_review" || (self.active() && cursor != 0) {
            return Err(Error::Identity);
        }
        if self.active() {
            Payload::verified(body.ok_or(Error::Identity)?, room, &self.hash)
                .map_err(|_| Error::Identity)?;
        }
        Ok(())
    }
}

impl Staged {
    fn duplicate(&self, tx: &Transaction<'_>, id: &str) -> Result<AdmissionResult, Error> {
        let key = params![id, self.phase, self.ordinal];
        let (history, room, body, cursor) = tx
            .query_row(FIND, key, |row| {
                Ok((
                    History::read(row)?,
                    row.get::<_, String>("room_id")?,
                    row.get::<_, Option<String>>("payload")?,
                    row.get::<_, u32>("chunks_sent")?,
                ))
            })
            .map_err(Error::stored)?;
        let generation = history
            .generation(&self.request_id)
            .ok_or(Error::Identity)?;
        history.check_live(&room, body.as_deref(), cursor)?;
        let same = self.hash == history.hash
            || super::fingerprint::matches_hash(&self.payload, &history.hash);
        if generation != 0 && !(self.waiting() && same) {
            return Err(Error::Identity);
        }
        if !same {
            if !self.waiting() {
                return Err(Error::CompletionConflict);
            }
            tx.execute(DIVERGENCE, key)?;
        }
        Ok(AdmissionResult::Duplicate)
    }

    fn waiting(&self) -> bool {
        matches!(
            self.phase.as_str(),
            "waiting" | "queued_waiting" | "chain_waiting"
        )
    }
}

fn payload(turn: &Turn, response: &Reply, ordinal: u32) -> Result<Payload, Error> {
    let text_payload = |kind: &str, text: &str| Payload {
        chat_id: turn.scope.room().into(),
        kind: kind.to_owned(),
        text: text.to_owned(),
        thread_id: turn.scope.thread().map(str::to_owned),
        image: None,
        fallback: None,
    };
    Ok(match response {
        Reply::Text(text) => text_payload("final", text),
        Reply::Notice(text) | Reply::Waiting(text) => text_payload("waiting", text),
        Reply::Help { image, text } => {
            let fallback = text_payload("final", text);
            let hash = digest(&serde_json::to_vec(&fallback).map_err(|_| Error::InvalidData)?);
            Payload {
                image: Some(Base64::encode_string(image)),
                fallback: Some(Fallback {
                    text: text.clone(),
                    phase: "fallback".into(),
                    client_request_id: request_id(&turn.message_id, "fallback", ordinal, 0),
                    payload: Box::new(fallback),
                    payload_hash: hash,
                }),
                ..text_payload("image", "")
            }
        }
    })
}

pub(super) fn chain_base(step: u32) -> Result<u32, Error> {
    step.checked_mul(4).ok_or(Error::InvalidData)
}

pub(super) fn prepare(turn: &Turn, replies: &[Reply]) -> Result<Vec<Staged>, Error> {
    let (prefix, base) = match turn.lane {
        Lane::Direct => ("", 0),
        Lane::Queued => ("queued_", 0),
        Lane::Chain { step, .. } => ("chain_", chain_base(step)?),
    };
    let mut replies_sent = base;
    let mut notices_sent = base;
    let mut waiting_sent = base;
    let mut records = Vec::with_capacity(replies.len());
    for reply in replies {
        let (role, counter) = match reply {
            Reply::Notice(_) => ("notice", &mut notices_sent),
            Reply::Waiting(_) => ("waiting", &mut waiting_sent),
            Reply::Text(_) | Reply::Help { .. } => ("reply", &mut replies_sent),
        };
        let ordinal = *counter;
        *counter = counter.checked_add(1).ok_or(Error::InvalidData)?;
        let phase = format!("{prefix}{role}");
        let request_id = request_id(&turn.message_id, &phase, ordinal, 0);
        let payload = serde_json::to_string(&payload(turn, reply, ordinal)?)
            .map_err(|_| Error::InvalidData)?;
        let hash = digest(payload.as_bytes());
        records.push(Staged {
            phase,
            ordinal,
            request_id,
            payload,
            hash,
        });
    }
    Ok(records)
}

pub(super) fn stage(
    tx: &Transaction<'_>,
    turn: &Turn,
    replies: &[Staged],
    now: i64,
) -> Result<Vec<AdmissionResult>, Error> {
    let source = Source {
        id: &turn.message_id,
        room: turn.scope.room(),
    };
    let window = Window::new(now)?;
    replies
        .iter()
        .map(|reply| insert(tx, source, reply, window))
        .collect()
}

#[derive(Clone, Copy)]
pub(super) struct Source<'a> {
    pub id: &'a str,
    pub room: &'a str,
}

#[derive(Clone, Copy)]
pub(super) struct Window {
    pub now: i64,
    pub available: i64,
    pub expires: i64,
}

impl Window {
    pub(super) fn new(now: i64) -> Result<Self, Error> {
        Ok(Self {
            now,
            available: now,
            expires: deadline(now, iris_client::REPLY_ADMISSION_RETENTION)?,
        })
    }
}

pub(super) fn insert(
    tx: &Transaction<'_>,
    source: Source<'_>,
    reply: &Staged,
    window: Window,
) -> Result<AdmissionResult, Error> {
    let Source { id, room } = source;
    let Window {
        now,
        available,
        expires,
    } = window;
    let inserted = tx.prepare_cached(INSERT)?.execute(params![
        id,
        reply.phase,
        reply.ordinal,
        room,
        reply.request_id,
        reply.payload,
        reply.hash,
        now,
        expires,
        available
    ])?;
    if inserted == 0 {
        return reply.duplicate(tx, id);
    }
    Ok(AdmissionResult::Accepted)
}
