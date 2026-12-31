use std::path::Path;

use envutil::{FileAccess, ReadError, read_protected};
use google_cloud_auth::credentials::{
    Credentials, external_account, external_account_authorized_user, impersonated, service_account,
    user_account,
};
use serde_json::Value;

use super::Error;

const MAX_BYTES: u64 = 64 * 1024;
const SCOPES: [&str; 1] = ["https://www.googleapis.com/auth/cloud-platform"];

fn read(path: &Path) -> Result<Value, Error> {
    if !path.is_absolute() {
        return Err(Error::Auth);
    }
    let data =
        read_protected(path, MAX_BYTES, FileAccess::OwnerOnly).map_err(Error::Credentials)?;
    jsonv::from_bytes(&data).map_err(|_| Error::Auth)
}

pub(super) fn reason(error: &ReadError) -> String {
    match error {
        ReadError::Io { source, .. } => format!("{error}: {source}"),
        _ => error.to_string(),
    }
}

pub(super) fn credentials(path: &Path) -> Result<Credentials, Error> {
    let value = read(path)?;
    match value["type"].as_str() {
        Some("service_account") => service_account::Builder::new(value)
            .with_access_specifier(service_account::AccessSpecifier::from_scopes(SCOPES))
            .build(),
        Some("authorized_user") => user_account::Builder::new(value)
            .with_scopes(SCOPES)
            .build(),
        Some("external_account") => external_account::Builder::new(value)
            .with_scopes(SCOPES)
            .build(),
        Some("impersonated_service_account") => impersonated::Builder::new(value)
            .with_scopes(SCOPES)
            .build(),
        Some("external_account_authorized_user") => {
            external_account_authorized_user::Builder::new(value).build()
        }
        _ => return Err(Error::Auth),
    }
    .map_err(|_| Error::Auth)
}

#[cfg(test)]
mod tests;
