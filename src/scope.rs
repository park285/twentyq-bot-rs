use iris_client::webhook::Message;
use sha2::{Digest, Sha256};

use crate::command::Command;

const PREFIX: &str = "roomthread:v2:";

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
        if self.thread.is_none() && !self.room.starts_with("roomthread:") {
            return self.room.clone();
        }
        format!(
            "{PREFIX}{}:{}:{}",
            self.room.len(),
            self.room,
            self.thread.as_deref().unwrap_or_default()
        )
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

struct Parts<'a> {
    room: &'a str,
    thread: Option<&'a str>,
}

impl Scope {
    fn parts(id: &str) -> Option<Parts<'_>> {
        let Some(suffix) = id.strip_prefix(PREFIX) else {
            return (!id.starts_with("roomthread:")).then_some(Parts {
                room: id,
                thread: None,
            });
        };
        let (length, rest) = suffix.split_once(':')?;
        if length.starts_with('0') || !length.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let (room, tail) = rest.split_at_checked(length.parse().ok()?)?;
        let thread = tail.strip_prefix(':')?;
        if room.is_empty()
            || room.trim() != room
            || thread.trim() != thread
            || (thread.is_empty() && !room.starts_with("roomthread:"))
        {
            return None;
        }
        Some(Parts {
            room,
            thread: (!thread.is_empty()).then_some(thread),
        })
    }

    pub(crate) fn session_room(id: &str) -> Option<&str> {
        Some(Self::parts(id)?.room)
    }

    pub(crate) fn room_id(value: &str) -> String {
        let id = value.trim();
        Self::parts(id).map_or(id, |key| key.room).to_owned()
    }

    pub(crate) fn from_pending(id: &str, room: &str, thread: Option<&str>) -> Option<Self> {
        let Parts {
            room: key_room,
            thread: key_thread,
        } = Self::parts(id)?;
        if key_room.trim() != key_room
            || nonempty(room).is_some_and(|room| room != key_room)
            || thread
                .and_then(nonempty)
                .is_some_and(|thread| Some(thread) != key_thread)
        {
            return None;
        }
        Self::new(key_room, key_thread).ok()
    }
}
