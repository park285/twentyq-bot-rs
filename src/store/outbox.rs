use serde::{Deserialize, Serialize};
use sqlitedb::rusqlite::{self, Row, Transaction, params};
use workercontract::AdmissionResult;

use super::{Error, deadline};
use crate::scope::digest;
use crate::turn::{Lane, Reply, Turn};

const INSERT: &str = include_str!("queries/admit_reply.sql");
const FIND: &str = include_str!("queries/find_reply.sql");
const DIVERGENCE: &str = include_str!("queries/mark_reply_divergence.sql");
const RECORD_WAITING: &str = include_str!("queries/record_waiting.sql");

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
    pub image_sha256: Option<String>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Fallback>,
}

impl Payload {
    pub(super) fn verified(
        raw: &str,
        room: &str,
        hash: &str,
        image: Option<&[u8]>,
    ) -> Result<(Self, String), Error> {
        let value: serde_json::Value = jsonv::from_str(raw).map_err(|_| Error::InvalidData)?;
        let payload: Self =
            serde_json::from_value(value.clone()).map_err(|_| Error::InvalidData)?;
        let serialized = serde_json::to_string(&payload).map_err(|_| Error::InvalidData)?;
        if (payload.kind == "image") != image.is_some()
            || payload.image_sha256 != image.map(digest)
            || payload.chat_id != room
            || payload.chat_id.trim().is_empty()
            || payload
                .thread_id
                .as_ref()
                .is_some_and(|s| s.trim().is_empty() || s.trim() != s)
            || serde_json::to_value(&payload).map_err(|_| Error::InvalidData)? != value
        {
            return Err(Error::InvalidData);
        }
        let canonical =
            super::fingerprint::verified_hash(&serialized, hash).ok_or(Error::InvalidData)?;
        Ok((payload, canonical))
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
    pub image: Option<&'static [u8]>,
    pub hash: String,
    pub waiting: Option<(&'static str, Waiting)>,
}

pub(super) struct Waiting {
    binding: String,
    chunks: u32,
}

impl Waiting {
    fn record(&self, tx: &Transaction<'_>, id: i64) -> rusqlite::Result<()> {
        tx.prepare_cached(RECORD_WAITING)?
            .execute(params![id, self.binding, self.chunks])?;
        Ok(())
    }

    pub(super) fn load(tx: &Transaction<'_>, reply_id: i64) -> rusqlite::Result<Option<Self>> {
        use sqlitedb::rusqlite::OptionalExtension;
        tx.prepare_cached(include_str!("queries/waiting_admission.sql"))?
            .query_row([reply_id], |row| {
                Ok(Self {
                    binding: row.get(0)?,
                    chunks: row.get(1)?,
                })
            })
            .optional()
    }

    pub(super) fn verify(
        &self,
        base: &str,
        payload: &Payload,
        [stored, canonical]: [&str; 2],
    ) -> Result<(), Error> {
        if payload.kind != "waiting" || payload.image_sha256.is_some() || payload.fallback.is_some()
        {
            return Err(Error::InvalidData);
        }
        if self.binding != Self::binding(base, payload, stored, self.chunks)?
            && (stored == canonical
                || self.binding != Self::binding(base, payload, canonical, self.chunks)?)
        {
            return Err(Error::InvalidData);
        }
        Ok(())
    }

    pub(super) fn has_chunks(&self, count: usize) -> bool {
        usize::try_from(self.chunks) == Ok(count)
    }

    fn binding(base: &str, payload: &Payload, hash: &str, chunks: u32) -> Result<String, Error> {
        let scope = (base, &payload.chat_id, &payload.thread_id, hash, chunks);
        Ok(digest(
            &serde_json::to_vec(&scope).map_err(|_| Error::InvalidData)?,
        ))
    }

    fn count(text: &str) -> Result<u32, Error> {
        use crate::messages::chunks::{LIMIT, split};
        if text.len() <= LIMIT {
            return Ok(1);
        }
        u32::try_from(split(text).count()).map_err(|_| Error::InvalidData)
    }

    fn new(base: &str, payload: &Payload, hash: &str) -> Result<Self, Error> {
        let chunks = Self::count(&payload.text)?;
        Ok(Self {
            binding: Self::binding(base, payload, hash, chunks)?,
            chunks,
        })
    }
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

    fn check_live(
        &self,
        room: &str,
        body: Option<&str>,
        image: Option<&[u8]>,
    ) -> Result<Option<Payload>, Error> {
        if self.state == "manual_review" {
            return Err(Error::Identity);
        }
        if self.active() {
            return Payload::verified(body.ok_or(Error::Identity)?, room, &self.hash, image)
                .map(|(payload, _)| Some(payload))
                .map_err(|_| Error::Identity);
        }
        Ok(None)
    }
}

struct CheckedWaiting {
    incoming: Payload,
    chunks: u32,
    recovered: Option<Waiting>,
}

struct Existing {
    id: i64,
    history: History,
    room: String,
    body: Option<String>,
    image: Option<Vec<u8>>,
    cursor: u32,
    admission: Option<Waiting>,
}

impl Existing {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        let binding: Option<String> = row.get("binding")?;
        let admission = match binding {
            Some(binding) => Some(Waiting {
                binding,
                chunks: row.get("chunks")?,
            }),
            None => None,
        };
        Ok(Self {
            id: row.get("id")?,
            history: History::read(row)?,
            room: row.get("room_id")?,
            body: row.get("payload")?,
            image: row.get("image_bytes")?,
            cursor: row.get("chunks_sent")?,
            admission,
        })
    }

    fn check(&self, id: &str, staged: &Staged, same: bool) -> Result<Option<Waiting>, Error> {
        let live =
            self.history
                .check_live(&self.room, self.body.as_deref(), self.image.as_deref())?;
        if let Some((_, waiting)) = &staged.waiting {
            let CheckedWaiting {
                incoming,
                chunks,
                recovered,
            } = self.check_waiting_id(id, staged, same)?;
            if let Some(payload) = live
                && (payload.chat_id != incoming.chat_id
                    || payload.thread_id != incoming.thread_id
                    || payload.kind != "waiting"
                    || payload.image_sha256.is_some()
                    || payload.fallback.is_some()
                    || Waiting::count(&payload.text)? != chunks)
            {
                return Err(Error::Identity);
            }
            if same && chunks != waiting.chunks {
                return Err(Error::Identity);
            }
            return Ok(recovered.filter(|_| self.history.active()));
        } else if (self.history.active() && self.cursor != 0)
            || self.history.generation(&staged.request_id) != Some(0)
        {
            return Err(Error::Identity);
        } else if !same {
            return Err(Error::CompletionConflict);
        }
        Ok(None)
    }

    fn legacy_waiting(&self, payload: &Payload, staged: &Staged) -> Result<Option<Waiting>, Error> {
        let (key, _) = staged.waiting.as_ref().ok_or(Error::Identity)?;
        let original = Payload {
            chat_id: payload.chat_id.clone(),
            thread_id: payload.thread_id.clone(),
            kind: "waiting".into(),
            image_sha256: None,
            fallback: None,
            text: crate::message_templates::Messages::embedded(&payload.chat_id).fixed(key),
        };
        let raw = serde_json::to_string(&original).map_err(|_| Error::Identity)?;
        if !super::fingerprint::matches_hash(&raw, &self.history.hash) {
            return Ok(None);
        }
        Waiting::new(&staged.request_id, &original, &self.history.hash).map(Some)
    }

    fn check_waiting_id(
        &self,
        id: &str,
        staged: &Staged,
        same: bool,
    ) -> Result<CheckedWaiting, Error> {
        let incoming: Payload =
            serde_json::from_str(&staged.payload).map_err(|_| Error::Identity)?;
        let accepted = self.history.state == "accepted";
        let chunk = match (accepted, self.cursor) {
            (true, 0) if self.admission.is_some() => return Err(Error::Identity),
            (true, cursor) => cursor.saturating_sub(1),
            (false, cursor) => cursor,
        };
        let base = request_id(id, &staged.phase, staged.ordinal, chunk);
        let generation = self.history.generation(&base).ok_or(Error::Identity)?;
        let (chunks, recovered) = if let Some(original) = &self.admission {
            let hash = if same {
                &staged.hash
            } else {
                &self.history.hash
            };
            original
                .verify(&staged.request_id, &incoming, [&self.history.hash, hash])
                .map_err(|_| Error::Identity)?;
            (original.chunks, None)
        } else if let Some(prior) = self.legacy_waiting(&incoming, staged)? {
            (prior.chunks, Some(prior))
        } else if generation == 0 && chunk == 0 && (same || self.history.active()) {
            (1, None)
        } else {
            return Err(Error::Identity);
        };
        if chunk >= chunks || (accepted && chunk + 1 != chunks) {
            return Err(Error::Identity);
        }
        Ok(CheckedWaiting {
            incoming,
            chunks,
            recovered,
        })
    }
}

impl Staged {
    fn duplicate(&self, tx: &Transaction<'_>, id: &str) -> Result<AdmissionResult, Error> {
        let key = params![id, self.phase, self.ordinal];
        let original = tx
            .prepare_cached(FIND)?
            .query_row(key, Existing::read)
            .map_err(Error::stored)?;
        let same = self.hash == original.history.hash
            || super::fingerprint::matches_hash(&self.payload, &original.history.hash)
            || (original.body.is_none()
                && super::reply_media::matches_receipt(self, &original.history.hash)?);
        if let Some(recovered) = original.check(id, self, same)? {
            recovered.record(tx, original.id)?;
        }
        if !same {
            tx.execute(DIVERGENCE, key)?;
        }
        Ok(AdmissionResult::Duplicate)
    }
}

fn payload(turn: &Turn, response: &Reply, ordinal: u32) -> Result<Payload, Error> {
    let text_payload = |kind: &str, text: &str| Payload {
        chat_id: turn.scope.room().into(),
        kind: kind.to_owned(),
        text: text.to_owned(),
        thread_id: turn.scope.thread().map(str::to_owned),
        image_sha256: None,
        fallback: None,
    };
    Ok(match response {
        Reply::Text(text) => text_payload("final", text),
        Reply::Notice(text) => text_payload("waiting", text),
        Reply::Waiting(notice) => text_payload("waiting", &notice.text),
        Reply::Help { image, text } => {
            let fallback = text_payload("final", text);
            let hash = digest(&serde_json::to_vec(&fallback).map_err(|_| Error::InvalidData)?);
            Payload {
                image_sha256: Some(digest(image)),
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
        let value = payload(turn, reply, ordinal)?;
        let payload = serde_json::to_string(&value).map_err(|_| Error::InvalidData)?;
        let hash = digest(payload.as_bytes());
        let waiting = match reply {
            Reply::Waiting(notice) => Some((notice.key, Waiting::new(&request_id, &value, &hash)?)),
            _ => None,
        };
        records.push(Staged {
            phase,
            ordinal,
            request_id,
            payload,
            image: if let Reply::Help { image, .. } = reply {
                Some(*image)
            } else {
                None
            },
            hash,
            waiting,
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
    if let Some(data) = reply.image {
        super::reply_media::record(tx, tx.last_insert_rowid(), data, None)?;
    }
    if let Some((_, waiting)) = &reply.waiting {
        waiting.record(tx, tx.last_insert_rowid())?;
    }
    Ok(AdmissionResult::Accepted)
}
