use base64ct::{Base64, Encoding};
use bytes::Bytes;
use serde::Serialize;
use serde_json::Value;
use sqlitedb::rusqlite::{OptionalExtension as _, Transaction, params};

use super::outbox::{Fallback, Payload, Staged};
use super::{Error, fingerprint};
use crate::scope::digest;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LegacyImage<'a> {
    chat_id: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread_id: Option<&'a str>,
    image: &'a str,
    #[serde(flatten)]
    fallback: Option<&'a Fallback>,
}

fn matches(payload: &Payload, image: &str, hash: &str) -> Result<bool, Error> {
    let old = LegacyImage {
        chat_id: &payload.chat_id,
        kind: &payload.kind,
        text: &payload.text,
        thread_id: payload.thread_id.as_deref(),
        image,
        fallback: payload.fallback.as_ref(),
    };
    let serialized = serde_json::to_string(&old).map_err(|_| Error::InvalidData)?;
    Ok(fingerprint::matches_hash(&serialized, hash))
}

pub(super) fn matches_receipt(staged: &Staged, hash: &str) -> Result<bool, Error> {
    let Some(bytes) = staged.image else {
        return Ok(false);
    };
    let payload: Payload = serde_json::from_str(&staged.payload).map_err(|_| Error::InvalidData)?;
    matches(&payload, &Base64::encode_string(bytes), hash)
}

pub(super) struct Converted {
    pub(super) payload: String,
    pub(super) hash: String,
    pub(super) bytes: Bytes,
}

pub(super) fn convert(raw: &str, room: &str, hash: &str) -> Result<Option<Converted>, Error> {
    let mut value: Value = jsonv::from_str(raw).map_err(|_| Error::InvalidData)?;
    if value["type"] != "image" {
        if value.get("image").is_some() {
            return Err(Error::InvalidData);
        }
        return Ok(None);
    }
    let Some(Value::String(encoded)) = value.as_object_mut().and_then(|v| v.remove("image")) else {
        return Err(Error::InvalidData);
    };
    let mut payload: Payload =
        serde_json::from_value(value.clone()).map_err(|_| Error::InvalidData)?;
    if payload.image_sha256.is_some()
        || payload.chat_id != room
        || encoded.is_empty()
        || serde_json::to_value(&payload).map_err(|_| Error::InvalidData)? != value
        || !matches(&payload, &encoded, hash)?
    {
        return Err(Error::InvalidData);
    }
    let data = Base64::decode_vec(&encoded).map_err(|_| Error::InvalidData)?;
    payload.image_sha256 = Some(digest(&data));
    let payload = serde_json::to_string(&payload).map_err(|_| Error::InvalidData)?;
    Ok(Some(Converted {
        hash: digest(payload.as_bytes()),
        payload,
        bytes: data.into(),
    }))
}

pub(super) fn record(
    tx: &Transaction<'_>,
    id: i64,
    data: &[u8],
    migrated: Option<&str>,
) -> Result<(), Error> {
    tx.prepare_cached(include_str!("queries/record_reply_media.sql"))?
        .execute(params![id, data, migrated])?;
    Ok(())
}

const RESIDUAL: &str = include_str!("queries/residual_reply_image.sql");

pub(super) fn ensure_converted(tx: &Transaction<'_>) -> Result<(), Error> {
    if tx.prepare(RESIDUAL)?.exists([i64::MIN])? {
        return Err(Error::InvalidData);
    }
    Ok(())
}

pub(super) fn migrate(tx: &Transaction<'_>, binary: bool) -> Result<(), Error> {
    let mut next = tx.prepare(if binary {
        RESIDUAL
    } else {
        include_str!("queries/legacy_reply_media.sql")
    })?;
    let mut replace = tx.prepare(include_str!("queries/replace_reply_media.sql"))?;
    let mut first = i64::MIN;
    while let Some((id, room, body, hash)) = next
        .query_row([first], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .optional()?
    {
        let converted = convert(&body, &room, &hash)?.ok_or(Error::InvalidData)?;
        record(tx, id, &converted.bytes, Some(&converted.hash))?;
        if replace.execute(params![id, converted.payload])? != 1 {
            return Err(Error::InvalidData);
        }
        let Some(next_id) = id.checked_add(1) else {
            break;
        };
        first = next_id;
    }
    Ok(())
}
