use base64ct::{Base64, Encoding};
use bytes::Bytes;
use iris_client::{ReplyMeta, ReplyPayload};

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
    pub(super) fn prepare(&self) -> Result<Prepared, Error> {
        let payload = Payload::verified(&self.payload, &self.room, &self.hash)?;
        let (content, more) = match (payload.kind.as_str(), payload.image) {
            ("final" | "waiting", None) if payload.fallback.is_none() => {
                let mut parts = split(&payload.text);
                let index = usize::try_from(self.cursor).map_err(|_| Error::InvalidData)?;
                if index >= parts.len() || parts[index].is_empty() {
                    return Err(Error::InvalidData);
                }
                let more = index + 1 < parts.len();
                (Content::Text(parts.swap_remove(index)), more)
            }
            ("image", Some(encoded))
                if self.cursor == 0 && payload.text.is_empty() && !encoded.is_empty() =>
            {
                let bytes = Base64::decode_vec(&encoded).map_err(|_| Error::InvalidData)?;
                (Content::Image(bytes.into()), false)
            }
            _ => return Err(Error::InvalidData),
        };
        let fallback = payload
            .fallback
            .map(|value| self.fallback(value, payload.thread_id.as_deref()))
            .transpose()?;
        let mut meta = ReplyMeta::new().with_client_request_id(&self.request_id);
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
            || body.image.is_some()
            || body.fallback.is_some()
        {
            return Err(Error::InvalidData);
        }
        Ok(Staged {
            phase: value.phase,
            ordinal: self.ordinal,
            request_id: value.client_request_id,
            payload: serialized,
            hash: value.payload_hash,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn chunk_boundaries_match_the_persisted_go_cursor() {
        let input = format!("{}\n나\n{}", "가".repeat(499), "다".repeat(501));
        assert_eq!(
            split(&input),
            ["가".repeat(499), "나".into(), "다".repeat(500), "다".into()]
        );
        assert_eq!(split("\n가\n\n나\n"), ["가\n\n나\n"]);
        assert_eq!(split(&format!("{}\n끝", "이".repeat(498))).len(), 1);
        assert_eq!(split(""), [""]);
    }
}
