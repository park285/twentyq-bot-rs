pub mod decisions;
pub mod endpoint;
mod error;
pub mod generate;

pub use error::{ApiError, DecodeError};

fn object<'de, T: serde::Deserialize<'de>>(raw: &'de [u8]) -> Result<Option<T>, DecodeError> {
    serde_json::from_slice::<Option<crate::de::Object<T>>>(raw)
        .map(|value| value.map(|object| object.0))
        .map_err(|error| DecodeError::from_json(&error))
}
