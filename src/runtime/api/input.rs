use bytes::Bytes;
use http::StatusCode;
use http_body::Body;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::Fault;
use crate::store::api::Write;

#[derive(Deserialize)]
struct Synonyms {
    canonical: String,
    aliases: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Audit {
    question_index: i32,
    verdict: String,
    #[serde(default)]
    reason: String,
    admin_user_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Refund {
    user_id: String,
    admin_user_id: String,
    #[serde(default)]
    reason: String,
}

async fn decode<T: DeserializeOwned, B: Body<Data = Bytes>>(body: B) -> Result<T, Fault> {
    let bytes = httputil::read_limited(body, 1 << 20)
        .await
        .map_err(|err| match err {
            httputil::ReadError::TooLarge { .. } => Fault::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "INVALID_REQUEST",
                "request body too large",
            ),
            httputil::ReadError::Body(_) => Fault::invalid(),
        })?;
    if bytes.is_empty() {
        return Err(Fault::new(
            StatusCode::BAD_REQUEST,
            "EMPTY_BODY",
            "request body is empty",
        ));
    }
    jsonv::from_bytes(&bytes).map_err(|_| Fault::invalid())
}

fn required(text: &str, max: usize) -> bool {
    !text.trim().is_empty() && text.chars().count() <= max
}

const fn check(valid: bool) -> Result<(), Fault> {
    if valid {
        Ok(())
    } else {
        Err(Fault::new(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "invalid field value",
        ))
    }
}

pub(super) fn synonym(text: &str) -> Result<String, Fault> {
    check(!text.chars().any(char::is_control))?;
    let normalized = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc().normalize(text.trim());
    check(required(&normalized, 128) && !crate::game::literal_key(&normalized).is_empty())?;
    Ok(normalized.into_owned())
}

pub(super) fn legacy_synonym(text: &str) -> Result<String, Fault> {
    check(!text.is_empty() && text.chars().count() <= 512)?;
    Ok(text.to_owned())
}

pub(super) fn synonym_query(text: &str) -> Result<String, Fault> {
    check(text.chars().count() <= 128)?;
    Ok(text.to_owned())
}

pub(super) async fn synonyms<B: Body<Data = Bytes>>(body: B) -> Result<Write, Fault> {
    let Synonyms { canonical, aliases } = decode(body).await?;
    let canonical = synonym(&canonical)?;
    check((1..=50).contains(&aliases.len()))?;
    let aliases = aliases
        .iter()
        .map(|s| synonym(s))
        .collect::<Result<Vec<_>, _>>()?;
    let canonical_key = crate::game::literal_key(&canonical);
    let mut seen = std::collections::HashSet::with_capacity(aliases.len());
    for alias in &aliases {
        let key = crate::game::literal_key(alias);
        check(key != canonical_key && seen.insert(key))?;
    }
    Ok(Write::Upsert { canonical, aliases })
}

pub(super) async fn audit<B: Body<Data = Bytes>>(game: &str, body: B) -> Result<Write, Fault> {
    let Audit {
        question_index: question,
        verdict,
        reason,
        admin_user_id: admin,
    } = decode(body).await?;
    check(
        question > 0
            && matches!(verdict.as_str(), "AI_CORRECT" | "AI_WRONG" | "UNCLEAR")
            && required(&admin, 64)
            && (reason.is_empty() || required(&reason, 1024)),
    )?;
    Ok(Write::Audit {
        game: game.into(),
        question,
        verdict,
        reason,
        admin,
    })
}

pub(super) async fn refund<B: Body<Data = Bytes>>(game: &str, body: B) -> Result<Write, Fault> {
    let Refund {
        user_id: user,
        admin_user_id: admin,
        reason,
    } = decode(body).await?;
    check(
        required(&user, 64)
            && required(&admin, 64)
            && (reason.is_empty() || required(&reason, 1024)),
    )?;
    Ok(Write::Refund {
        game: game.into(),
        user,
        admin,
        reason,
    })
}
