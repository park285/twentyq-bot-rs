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

pub(super) fn apply(tx: &Transaction<'_>) -> Result<(), Error> {
    if ready(tx)? {
        return Ok(());
    }
    tx.execute_batch(include_str!("queries/create_scope_map.sql"))?;
    map_stored_scopes(tx)?;
    map_messages(tx)?;
    tx.execute_batch(include_str!("queries/rewrite_scopes.sql"))?;
    super::reply_media::migrate(tx)?;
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

pub(super) fn converted_id(id: &str) -> Result<String, Error> {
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

fn remember(tx: &Transaction<'_>, old: &str, new: &str) -> Result<(), Error> {
    if old != new {
        tx.prepare_cached(include_str!("queries/remember_scope.sql"))?
            .execute(params![old, new, token(old), token(new)])?;
    }
    Ok(())
}

fn map_stored_scopes(tx: &Transaction<'_>) -> Result<(), Error> {
    let mut statement = tx.prepare(include_str!("queries/legacy_scopes.sql"))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let old = row.get_ref(0)?.as_str().map_err(|_| Error::Identity)?;
        remember(tx, old, &converted_id(old)?)?;
    }
    let mut replies = tx.prepare(include_str!("queries/legacy_reply_scopes.sql"))?;
    let mut rows = replies.query([])?;
    while let Some(row) = rows.next()? {
        let room: String = row.get(0)?;
        let thread: String = row.get(1)?;
        let scope = Scope::new(&room, Some(&thread)).map_err(|_| Error::Identity)?;
        remember(tx, &old_id(&scope), &scope.id())?;
    }
    Ok(())
}

fn map_messages(tx: &Transaction<'_>) -> Result<(), Error> {
    let mut statement = tx.prepare(include_str!("queries/legacy_scope_messages.sql"))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let bytes = row
            .get_ref(1)?
            .as_str()
            .map_err(|_| Error::InvalidData)?
            .as_bytes();
        let Ok(message) = webhook::decode_message(bytes) else {
            continue;
        };
        let stored = row.get_ref(0)?.as_str().map_err(|_| Error::Identity)?;
        if let Some(scope) = message_scope(&message, stored) {
            remember(tx, &old_id(&scope), &scope.id())?;
        }
    }
    Ok(())
}

pub(super) fn message_scope(message: &webhook::Message, stored: &str) -> Option<Scope> {
    [
        message.json.thread_id.as_deref(),
        Some(message.json.chat_log_id.as_str()),
        None,
    ]
    .into_iter()
    .filter_map(|thread| Scope::new(&message.room, thread).ok())
    .find(|scope| token(&old_id(scope)) == stored)
}
