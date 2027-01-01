use serde::Deserialize;
use serde_json::error::Category;

use crate::de::{Object, nullable};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ApiError {
    #[serde(deserialize_with = "nullable")]
    pub code: i64,
    #[serde(deserialize_with = "nullable")]
    pub message: String,
    #[serde(deserialize_with = "nullable")]
    pub status: String,
}

#[derive(Deserialize)]
struct Envelope {
    error: Option<Object<ApiError>>,
}

impl ApiError {
    pub fn from_body(raw: &[u8]) -> Option<Self> {
        let Object(error) = object::<Envelope>(raw).ok()??.error?;
        Some(error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("response is not valid JSON")]
    Syntax,
    #[error("response has an unexpected shape")]
    Shape,
    #[error("event stream block has an unknown field")]
    Field,
    #[error("provider reported an error")]
    Api(ApiError),
}

impl DecodeError {
    pub const fn kind(&self) -> crate::ErrorKind {
        match self {
            Self::Syntax | Self::Shape | Self::Field => crate::ErrorKind::InvalidResponse,
            Self::Api(_) => crate::ErrorKind::Provider,
        }
    }

    pub(crate) fn from_json(error: &serde_json::Error) -> Self {
        if error.classify() == Category::Data {
            Self::Shape
        } else {
            Self::Syntax
        }
    }
}

pub(super) fn object<'de, T: Deserialize<'de>>(raw: &'de [u8]) -> Result<Option<T>, DecodeError> {
    serde_json::from_slice::<Option<Object<T>>>(raw)
        .map(|value| value.map(|object| object.0))
        .map_err(|error| DecodeError::from_json(&error))
}
