use base64ct::{Base64, Encoding};
use bytes::Bytes;
use iris_client::{ReplyMeta, ReplyPayload};
use serde_json::Value;

use super::Attempt;
use crate::scope::digest;
use crate::store::Error;
use crate::store::outbox::{Fallback, Payload, Staged, request_id};

const LIMIT: usize = 500;

fn chunks(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut chunk = String::new();
    let mut len = 0;
    for mut line in text.split('\n') {
        loop {
            let end = line
                .char_indices()
                .nth(LIMIT)
                .map_or(line.len(), |(n, _)| n);
            let (part, rest) = line.split_at(end);
            let size = part.chars().count();
            if len + usize::from(len > 0) + size > LIMIT {
                parts.push(std::mem::take(&mut chunk));
                len = 0;
            }
            if len > 0 {
                chunk.push('\n');
                len += 1;
            }
            chunk.push_str(part);
            len += size;
            if rest.is_empty() {
                break;
            }
            line = rest;
        }
    }
    if !chunk.is_empty() || parts.is_empty() {
        parts.push(chunk);
    }
    parts
}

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

fn matches_hash(serialized: &str, expected: &str) -> bool {
    digest(serialized.as_bytes()) == expected
        || (serialized.contains(['&', '<', '>', '\u{2028}', '\u{2029}'])
            && crate::store::statistics::escaped_hash(serialized) == expected)
}

impl Attempt {
    pub(super) fn prepare(&self) -> Result<Prepared, Error> {
        let value: Value = jsonv::from_str(&self.payload).map_err(|_| Error::InvalidData)?;
        let payload: Payload =
            serde_json::from_value(value.clone()).map_err(|_| Error::InvalidData)?;
        let serialized = serde_json::to_string(&payload).map_err(|_| Error::InvalidData)?;
        if payload.chat_id != self.room
            || payload.chat_id.trim().is_empty()
            || payload
                .thread_id
                .as_ref()
                .is_some_and(|s| s.trim().is_empty() || s.trim() != s)
            || !matches_hash(&serialized, &self.hash)
            || serde_json::to_value(&payload).map_err(|_| Error::InvalidData)? != value
        {
            return Err(Error::InvalidData);
        }
        let (content, more) = match (payload.kind.as_str(), payload.image) {
            ("final" | "waiting", None) if payload.fallback.is_none() => {
                let mut parts = chunks(&payload.text);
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
    use super::chunks;

    #[test]
    fn chunk_boundaries_match_the_persisted_go_cursor() {
        let input = format!("{}\n나\n{}", "가".repeat(499), "다".repeat(501));
        assert_eq!(
            chunks(&input),
            ["가".repeat(499), "나".into(), "다".repeat(500), "다".into()]
        );
        assert_eq!(chunks("\n가\n\n나\n"), ["가\n\n나\n"]);
        assert_eq!(chunks(&format!("{}\n끝", "이".repeat(498))).len(), 1);
        assert_eq!(chunks(""), [""]);
    }
}
