use aws_lc_rs::digest;
use iris_client::webhook::Message;

use crate::command::Command;

const PREFIX: &str = "roomthread:v2:";
const MAX_COMPONENT_CHARS: usize = 256;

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
    #[error("invalid room or thread identifier")]
    Identifier,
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
        let room = nonempty(room).ok_or(Error::Room)?;
        let thread = thread.and_then(nonempty);
        if !valid_target(room, thread) {
            return Err(Error::Identifier);
        }
        Ok(Self {
            room: room.to_owned(),
            thread: thread.map(str::to_owned),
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

fn valid_component(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && text.chars().count() <= MAX_COMPONENT_CHARS
        && !text.chars().any(char::is_control)
}

fn valid_target(room: &str, thread: Option<&str>) -> bool {
    valid_component(room) && thread.map_or(!matches!(room, "." | ".."), valid_component)
}

fn nonempty(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

pub(crate) fn token(text: &str) -> String {
    format!("sha256:{}", digest(text.trim().as_bytes()))
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    hex::encode(digest::digest(&digest::SHA256, bytes))
}

struct Parts<'a> {
    room: &'a str,
    thread: Option<&'a str>,
}

impl Scope {
    fn parts(id: &str) -> Option<Parts<'_>> {
        let Some(suffix) = id.strip_prefix(PREFIX) else {
            return (!id.starts_with("roomthread:") && valid_target(id, None)).then_some(Parts {
                room: id,
                thread: None,
            });
        };
        let (length, rest) = suffix.split_once(':')?;
        if length.starts_with('0') || !length.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let (room, tail) = rest.split_at_checked(length.parse().ok()?)?;
        let value = tail.strip_prefix(':')?;
        let thread = (!value.is_empty()).then_some(value);
        (valid_target(room, thread) && (thread.is_some() || room.starts_with("roomthread:")))
            .then_some(Parts { room, thread })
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
        if nonempty(room).is_some_and(|room| room != key_room)
            || thread
                .and_then(nonempty)
                .is_some_and(|thread| Some(thread) != key_thread)
        {
            return None;
        }
        Some(Self {
            room: key_room.to_owned(),
            thread: key_thread.map(str::to_owned),
        })
    }
}
