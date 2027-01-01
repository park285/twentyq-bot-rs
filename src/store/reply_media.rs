use base64ct::{Base64, Encoding};
use serde::Serialize;
use sqlitedb::rusqlite::{Transaction, params};

use super::reply_payload::{Fallback, Payload};
use super::{error::Error, fingerprint};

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

pub(super) fn matches_receipt(raw: &str, image: Option<&[u8]>, hash: &str) -> Result<bool, Error> {
    let Some(bytes) = image else {
        return Ok(false);
    };
    let payload: Payload = serde_json::from_str(raw).map_err(|_| Error::InvalidData)?;
    let old = LegacyImage {
        chat_id: &payload.chat_id,
        kind: &payload.kind,
        text: &payload.text,
        thread_id: payload.thread_id.as_deref(),
        image: &Base64::encode_string(bytes),
        fallback: payload.fallback.as_ref(),
    };
    let serialized = serde_json::to_string(&old).map_err(|_| Error::InvalidData)?;
    Ok(fingerprint::matches_hash(&serialized, hash))
}

pub(super) fn record(tx: &Transaction<'_>, id: i64, data: &[u8]) -> Result<(), Error> {
    tx.prepare_cached(include_str!("queries/record_reply_media.sql"))?
        .execute(params![id, data])?;
    Ok(())
}
