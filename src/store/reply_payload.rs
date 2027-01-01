use serde::{Deserialize, Serialize};

use super::error::Error;
use crate::scope::digest;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Payload {
    pub chat_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_sha256: Option<String>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Fallback>,
}

impl Payload {
    pub(super) fn verified(
        raw: &str,
        room: &str,
        hash: &str,
        image: Option<&[u8]>,
    ) -> Result<(Self, String), Error> {
        let value: serde_json::Value = jsonv::from_str(raw).map_err(|_| Error::InvalidData)?;
        let payload: Self =
            serde_json::from_value(value.clone()).map_err(|_| Error::InvalidData)?;
        let serialized = serde_json::to_string(&payload).map_err(|_| Error::InvalidData)?;
        if (payload.kind == "image") != image.is_some()
            || payload.image_sha256 != image.map(digest)
            || payload.chat_id != room
            || payload.chat_id.trim().is_empty()
            || payload
                .thread_id
                .as_ref()
                .is_some_and(|s| s.trim().is_empty() || s.trim() != s)
            || serde_json::to_value(&payload).map_err(|_| Error::InvalidData)? != value
        {
            return Err(Error::InvalidData);
        }
        let canonical =
            super::fingerprint::verified_hash(&serialized, hash).ok_or(Error::InvalidData)?;
        Ok((payload, canonical))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Fallback {
    #[serde(rename = "fallbackText")]
    pub text: String,
    #[serde(rename = "fallbackPhase")]
    pub phase: String,
    #[serde(rename = "fallbackClientRequestId")]
    pub client_request_id: String,
    #[serde(rename = "fallbackPayload")]
    pub payload: Box<Payload>,
    #[serde(rename = "fallbackPayloadHash")]
    pub payload_hash: String,
}
