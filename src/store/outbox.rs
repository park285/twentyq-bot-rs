use base64ct::{Base64, Encoding};
use serde::{Deserialize, Serialize};
use sqlitedb::rusqlite::{Transaction, params};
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

pub(super) fn prepare(turn: &Turn, replies: &[Reply]) -> Result<Vec<Staged>, Error> {
    let (prefix, base) = match turn.lane {
        Lane::Direct => ("", 0),
        Lane::Queued => ("queued_", 0),
        Lane::Chain { step, .. } => ("chain_", step.saturating_mul(4)),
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
        *counter += 1;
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
        let (request, hash): (String, String) =
            tx.query_row(FIND, params![id, reply.phase, reply.ordinal], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        if request != reply.request_id {
            return Err(Error::Identity);
        }
        if hash != reply.hash {
            tx.execute(DIVERGENCE, params![id, reply.phase, reply.ordinal])?;
        }
        return Ok(AdmissionResult::Duplicate);
    }
    Ok(AdmissionResult::Accepted)
}
