use bytes::Bytes;
use iris_client::{ClientRequestId, ReplyMeta, ReplyPayload};

use super::Attempt;
use crate::messages::chunks::split;
use crate::store::Error;
use crate::store::fingerprint::matches_hash;
use crate::store::outbox::{Fallback, Payload, Staged, request_id};

pub(super) enum Content {
    Text(String),
    Image(Bytes),
}

pub(super) struct Request {
    pub room: String,
    pub meta: ReplyMeta,
    pub content: Content,
}

impl Request {
    pub fn wire(&self) -> ReplyPayload<'_> {
        match &self.content {
            Content::Text(text) => ReplyPayload::text(text, &[]),
            Content::Image(data) => ReplyPayload::image(data.clone(), None),
        }
    }
}

pub(super) struct Prepared {
    pub request: Request,
    pub more: bool,
    pub fallback: Option<Staged>,
}

impl Attempt {
    fn verify_waiting(&self, prefix: &str, payload: &Payload, hash: &str) -> Result<(), Error> {
        if let Some(original) = &self.admission {
            original.verify(
                &request_id(&self.message_id, &self.phase, self.ordinal, 0),
                payload,
                [&self.hash, hash],
            )?;
        } else if matches!(
            self.phase.as_str(),
            "waiting" | "queued_waiting" | "chain_waiting"
        ) && self.generation.is_some_and(|generation| generation > 0)
            && (self.ordinal != 0
                || self.cursor != 0
                || self
                    .legacy
                    .as_ref()
                    .is_none_or(|notice| !notice.matches(prefix, &self.message_id, payload)))
        {
            return Err(Error::InvalidData);
        }
        Ok(())
    }

    fn prepare_text(&self, text: &str) -> Result<(Content, bool), Error> {
        let index = usize::try_from(self.cursor).map_err(|_| Error::InvalidData)?;
        let mut chunks = split(text);
        let part = chunks
            .nth(index)
            .filter(|part| !part.is_empty())
            .ok_or(Error::InvalidData)?;
        let (more, count) = if self.admission.is_some() {
            let rest = chunks.count();
            (
                rest > 0,
                index.checked_add(1).and_then(|n| n.checked_add(rest)),
            )
        } else {
            (chunks.next().is_some(), None)
        };
        if let Some(waiting) = &self.admission
            && count.is_none_or(|total| !waiting.has_chunks(total))
        {
            return Err(Error::InvalidData);
        }
        Ok((Content::Text(part.to_owned()), more))
    }

    pub(super) fn prepare(&self, prefix: &str) -> Result<Prepared, Error> {
        let (payload, hash) =
            Payload::verified(&self.payload, &self.room, &self.hash, self.image.as_deref())?;
        self.verify_waiting(prefix, &payload, &hash)?;
        let (content, more) = match (payload.kind.as_str(), &self.image) {
            ("final" | "waiting", None) if payload.fallback.is_none() => {
                self.prepare_text(&payload.text)?
            }
            ("image", Some(data))
                if self.cursor == 0 && payload.text.is_empty() && !data.is_empty() =>
            {
                (Content::Image(data.clone()), false)
            }
            _ => return Err(Error::InvalidData),
        };
        let fallback = payload
            .fallback
            .map(|value| self.fallback(value, payload.thread_id.as_deref()))
            .transpose()?;
        let id = ClientRequestId::new(&self.request_id).map_err(|_| Error::InvalidData)?;
        let mut meta = ReplyMeta::new().with_client_request_id(id);
        if let Some(thread_id) = payload.thread_id {
            meta = meta.with_thread_id(thread_id);
        }
        Ok(Prepared {
            request: Request {
                room: self.room.clone(),
                meta,
                content,
            },
            more,
            fallback,
        })
    }

    fn fallback(&self, value: Fallback, thread: Option<&str>) -> Result<Staged, Error> {
        let body = value.payload;
        let serialized = serde_json::to_string(&body).map_err(|_| Error::InvalidData)?;
        if value.phase != "fallback"
            || value.client_request_id != request_id(&self.message_id, "fallback", self.ordinal, 0)
            || !matches_hash(&serialized, &value.payload_hash)
            || body.chat_id != self.room
            || body.thread_id.as_deref() != thread
            || body.kind != "final"
            || body.text != value.text
            || body.text.trim().is_empty()
            || body.image_sha256.is_some()
            || body.fallback.is_some()
        {
            return Err(Error::InvalidData);
        }
        Ok(Staged {
            phase: value.phase,
            ordinal: self.ordinal,
            request_id: value.client_request_id,
            payload: serialized,
            image: None,
            hash: value.payload_hash,
            waiting: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::messages::chunks::split;

    #[test]
    fn chunk_boundaries_match_the_persisted_go_cursor() {
        let input = format!("{}\n나\n{}", "가".repeat(499), "다".repeat(501));
        assert_eq!(
            split(&input).collect::<Vec<_>>(),
            ["가".repeat(499), "나".into(), "다".repeat(500), "다".into()]
        );
        assert!(split("\n가\n\n나\n").eq(["가\n\n나\n"]));
        assert_eq!(split(&format!("{}\n끝", "이".repeat(498))).count(), 1);
        assert!(split("").eq([""]));
    }
}
