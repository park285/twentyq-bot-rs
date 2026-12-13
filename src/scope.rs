use base64ct::{Base64UrlUnpadded, Encoding};
use iris_client::webhook::Message;
use sha2::{Digest, Sha256};

use crate::command::Command;

#[derive(Clone, PartialEq, Eq)]
pub struct Scope {
    room: String,
    thread: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("a room is required")]
    Room,
    #[error("starting a game requires a thread or chat log identifier")]
    StartThread,
}

impl Scope {
    pub fn from_message(message: &Message, prefix: &str) -> Result<Self, Error> {
        let json = &message.json;
        let room = nonempty(&message.room).ok_or(Error::Room)?;
        let thread = match json.thread_id.as_deref().and_then(nonempty) {
            Some(id) => Some(id),
            None if matches!(json.message_type.as_str(), "" | "1")
                && matches!(
                    Command::parse(prefix, &message.msg),
                    Some(Command::Start(_))
                ) =>
            {
                Some(nonempty(&json.chat_log_id).ok_or(Error::StartThread)?)
            }
            None => None,
        };
        Self::new(room, thread)
    }

    pub(crate) fn new(room: &str, thread: Option<&str>) -> Result<Self, Error> {
        Ok(Self {
            room: nonempty(room).ok_or(Error::Room)?.to_owned(),
            thread: thread.and_then(nonempty).map(str::to_owned),
        })
    }

    pub fn room(&self) -> &str {
        &self.room
    }

    pub fn thread(&self) -> Option<&str> {
        self.thread.as_deref()
    }

    pub fn id(&self) -> String {
        match &self.thread {
            Some(thread) => format!(
                "roomthread:v1:{}:{}",
                Base64UrlUnpadded::encode_string(self.room.as_bytes()),
                Base64UrlUnpadded::encode_string(thread.as_bytes())
            ),
            None => self.room.clone(),
        }
    }
}

fn nonempty(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

pub(crate) fn token(text: &str) -> String {
    format!("sha256:{}", digest(text.trim().as_bytes()))
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

impl Scope {
    pub(crate) fn room_id(value: &str) -> String {
        let id = value.trim();
        id.strip_prefix("roomthread:v1:")
            .and_then(|suffix| suffix.split_once(':'))
            .and_then(|(encoded, _)| Base64UrlUnpadded::decode_vec(encoded).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|room| nonempty(&room).map(str::to_owned))
            .unwrap_or_else(|| id.to_owned())
    }

    pub(crate) fn from_pending(id: &str, room: &str, thread: Option<&str>) -> Option<Self> {
        let room = if let Some(room) = nonempty(room) {
            room.to_owned()
        } else if let Some((encoded, _)) = id
            .strip_prefix("roomthread:v1:")
            .and_then(|s| s.split_once(':'))
        {
            String::from_utf8(Base64UrlUnpadded::decode_vec(encoded).ok()?).ok()?
        } else {
            nonempty(id)?.to_owned()
        };
        let decoded;
        let thread = if thread.and_then(nonempty).is_none()
            && let Some((_, encoded)) = id
                .strip_prefix("roomthread:v1:")
                .and_then(|s| s.split_once(':'))
        {
            decoded = String::from_utf8(Base64UrlUnpadded::decode_vec(encoded).ok()?).ok()?;
            Some(decoded.as_str())
        } else {
            thread
        };
        let scope = Self::new(&room, thread).ok()?;
        (scope.id() == id).then_some(scope)
    }
}
