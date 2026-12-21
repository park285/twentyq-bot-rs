use base64ct::{Base64UrlUnpadded, Encoding as _};
use iris_client::webhook;
use sqlitedb::rusqlite::{Transaction, params};

use super::Error;
use crate::scope::{Scope, token};

const OLD_PREFIX: &str = "roomthread:v1:";

pub(super) fn ready(tx: &Transaction<'_>) -> Result<bool, Error> {
    Ok(
        tx.query_one(include_str!("queries/read_binary_storage.sql"), [], |row| {
            row.get(0)
        })?,
    )
}

pub(super) fn keys_checked(tx: &Transaction<'_>) -> Result<bool, Error> {
    Ok(
        tx.query_one(include_str!("queries/scope_keys_checked.sql"), [], |row| {
            row.get(0)
        })?,
    )
}

pub(super) fn apply(tx: &Transaction<'_>, clock: &super::Clock) -> Result<(), Error> {
    if keys_checked(tx)? {
        return super::reply_media::migrate(tx, true);
    }
    let binary = ready(tx)?;
    super::cleanup::expire_game_scopes(tx, clock.now()?)?;
    tx.execute_batch(include_str!("queries/create_scope_map.sql"))?;
    map_messages(tx, binary)?;
    map_pending(tx, binary)?;
    map_runtime(tx, binary)?;
    if !binary {
        map_replies(tx)?;
        tx.execute_batch(include_str!("queries/rewrite_players.sql"))?;
    }
    super::reply_media::migrate(tx, binary)?;
    tx.execute_batch(include_str!("queries/rewrite_queue_keys.sql"))?;
    if tx.execute(include_str!("queries/finish_binary_storage.sql"), [])? != 1 {
        return Err(Error::InvalidData);
    }
    Ok(())
}

pub(super) fn old_id(scope: &Scope) -> String {
    let Some(thread) = scope.thread() else {
        return scope.room().to_owned();
    };
    format!(
        "{OLD_PREFIX}{}:{}",
        Base64UrlUnpadded::encode_string(scope.room().as_bytes()),
        Base64UrlUnpadded::encode_string(thread.as_bytes())
    )
}

fn decode(value: &str) -> Result<String, Error> {
    let bytes = Base64UrlUnpadded::decode_vec(value).map_err(|_| Error::Identity)?;
    String::from_utf8(bytes).map_err(|_| Error::Identity)
}

fn converted_id(id: &str) -> Result<String, Error> {
    let Some(parts) = id.strip_prefix(OLD_PREFIX) else {
        return Ok(Scope::new(id, None).map_err(|_| Error::Identity)?.id());
    };
    let (room, thread) = parts.split_once(':').ok_or(Error::Identity)?;
    let scope = Scope::new(&decode(room)?, Some(&decode(thread)?)).map_err(|_| Error::Identity)?;
    if old_id(&scope) != id {
        return Err(Error::Identity);
    }
    Ok(scope.id())
}

#[derive(Default)]
struct Source<'a> {
    message: Option<&'a str>,
    claim: Option<&'a str>,
    pending: Option<i64>,
}

fn remember(tx: &Transaction<'_>, old: &str, new: &str, source: &Source<'_>) -> Result<(), Error> {
    if old.starts_with("roomthread:") {
        tx.prepare_cached(include_str!("queries/remember_scope.sql"))?
            .execute(params![
                new,
                token(old),
                token(new),
                source.message,
                source.claim,
                source.pending
            ])?;
    }
    Ok(())
}

fn runtime_id(tx: &Transaction<'_>, stored: &str, binary: bool) -> Result<String, Error> {
    let previous;
    let old = if binary {
        let current = Scope::from_pending(stored, "", None).ok_or(Error::Identity)?;
        previous = old_id(&current);
        previous.as_str()
    } else {
        stored
    };
    if !old.starts_with(OLD_PREFIX) {
        return Ok(Scope::new(old, None).map_err(|_| Error::Identity)?.id());
    }
    let mut owners = tx.prepare_cached(include_str!("queries/scope_targets.sql"))?;
    let mut rows = owners.query([stored])?;
    let row = rows.next()?.ok_or(Error::Identity)?;
    let room = text(row, 0)?;
    let thread: Option<String> = row.get(1)?;
    let owner = Scope::new(room, thread.as_deref()).map_err(|_| Error::Identity)?;
    if owner.room() != room || owner.thread() != thread.as_deref() || old_id(&owner) != old {
        return Err(Error::Identity);
    }
    Ok(owner.id())
}

fn map_runtime(tx: &Transaction<'_>, binary: bool) -> Result<(), Error> {
    let mut statement = tx.prepare(include_str!("queries/legacy_scopes.sql"))?;
    let mut rows = statement.query([])?;
    let mut stage = tx.prepare(include_str!("queries/stage_runtime.sql"))?;
    let mut changed = false;
    while let Some(row) = rows.next()? {
        let stored = text(row, 0)?;
        if !stored.starts_with("roomthread:") {
            Scope::session_room(stored).ok_or(Error::Identity)?;
            continue;
        }
        let new = runtime_id(tx, stored, binary)?;
        changed |= new != stored;
        stage.execute(params![stored, new])?;
    }
    if changed {
        let rewrite = include_str!("queries/rewrite_scopes.sql");
        tx.execute_batch(rewrite)?;
        tx.execute_batch(include_str!("queries/advance_scopes.sql"))?;
        tx.execute_batch(rewrite)?;
    }
    Ok(())
}

fn text<'a>(row: &'a sqlitedb::rusqlite::Row<'_>, index: usize) -> Result<&'a str, Error> {
    row.get_ref(index)?.as_str().map_err(|_| Error::Identity)
}

fn map_replies(tx: &Transaction<'_>) -> Result<(), Error> {
    let mut replies = tx.prepare(include_str!("queries/legacy_reply_scopes.sql"))?;
    let mut rows = replies.query([])?;
    while let Some(row) = rows.next()? {
        let thread: Option<String> = row.get(1)?;
        let scope = Scope::new(text(row, 0)?, thread.as_deref()).map_err(|_| Error::Identity)?;
        let message = token(text(row, 2)?);
        remember(
            tx,
            &old_id(&scope),
            &scope.id(),
            &Source {
                message: Some(&message),
                ..Source::default()
            },
        )?;
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct PendingKey {
    #[serde(rename = "roomId")]
    room: Option<String>,
    #[serde(rename = "threadId")]
    thread: Option<String>,
    #[serde(rename = "messageId")]
    message: Option<String>,
}

impl PendingKey {
    fn target(&self, stored: &str, binary: bool) -> Result<String, Error> {
        let room = self.room.as_deref().unwrap_or_default();
        let thread = self.thread.as_deref();
        if binary && Scope::from_pending(stored, room, thread).is_some() {
            return Ok(stored.to_owned());
        }
        let previous;
        let old = if binary {
            previous = old_id(&Scope::from_pending(stored, "", None).ok_or(Error::Identity)?);
            &previous
        } else {
            stored
        };
        if let Ok(explicit) = Scope::new(room, thread)
            && old_id(&explicit) == old
        {
            return Ok(explicit.id());
        }
        let id = converted_id(old)?;
        Scope::from_pending(&id, room, thread).ok_or(Error::Identity)?;
        Ok(id)
    }
}

pub(super) fn pending_id(stored: &str, raw: &str) -> Result<String, Error> {
    let key: PendingKey = serde_json::from_str(raw).map_err(|_| Error::InvalidData)?;
    key.target(stored, false)
}

fn map_pending(tx: &Transaction<'_>, binary: bool) -> Result<(), Error> {
    let mut statement = tx.prepare(include_str!("queries/legacy_pending_scopes.sql"))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let old = text(row, 1)?;
        let key: PendingKey =
            serde_json::from_str(text(row, 2)?).map_err(|_| Error::InvalidData)?;
        let claim: Option<String> = row.get(3)?;
        let message = key.message.as_deref().map(token);
        let source = Source {
            message: message.as_deref(),
            claim: claim.as_deref(),
            pending: Some(row.get(0)?),
        };
        remember(tx, old, &key.target(old, binary)?, &source)?;
    }
    Ok(())
}

fn map_messages(tx: &Transaction<'_>, binary: bool) -> Result<(), Error> {
    let mut statement = tx.prepare(include_str!("queries/legacy_scope_messages.sql"))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let Ok(message) = webhook::decode_message(text(row, 1)?.as_bytes()) else {
            continue;
        };
        let stored = text(row, 0)?;
        if message.room.chars().any(char::is_control)
            || message
                .json
                .thread_id
                .as_deref()
                .is_some_and(|s| s.chars().any(char::is_control))
        {
            return Err(Error::Identity);
        }
        let Some((old, new)) = message_keys(&message, stored, binary) else {
            continue;
        };
        let claim: Option<String> = row.get(3)?;
        let source = Source {
            message: Some(text(row, 2)?),
            claim: claim.as_deref(),
            pending: None,
        };
        remember(tx, &old, &new, &source)?;
    }
    Ok(())
}

fn message_keys(
    message: &webhook::Message,
    stored: &str,
    binary: bool,
) -> Option<(String, String)> {
    if !binary {
        let scope = message_scope(message, stored)?;
        return Some((old_id(&scope), scope.id()));
    }
    for scope in candidates(message) {
        let new = scope.id();
        if token(&new) == stored {
            return Some((new.clone(), new));
        }
        let old = old_id(&scope);
        if !old.starts_with(OLD_PREFIX) {
            continue;
        }
        let other = if scope.thread().is_some() {
            let Ok(literal) = Scope::new(&old, None) else {
                continue;
            };
            literal.id()
        } else {
            converted_id(&old).ok()?
        };
        if token(&other) == stored {
            return Some((other, new));
        }
    }
    None
}

fn candidates(message: &webhook::Message) -> impl Iterator<Item = Scope> + '_ {
    [
        message.json.thread_id.as_deref(),
        Some(message.json.chat_log_id.as_str()),
        None,
    ]
    .into_iter()
    .filter_map(move |thread| Scope::new(&message.room, thread).ok())
}

pub(super) fn message_scope(message: &webhook::Message, stored: &str) -> Option<Scope> {
    candidates(message).find(|scope| token(&old_id(scope)) == stored)
}
