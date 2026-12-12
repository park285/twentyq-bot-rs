use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use google_cloud_auth::credentials::{
    Credentials, external_account, external_account_authorized_user, impersonated, service_account,
    user_account,
};
use rustix::fs::{Mode, OFlags};
use serde_json::Value;
use zeroize::Zeroizing;

use super::Error;

const MAX_BYTES: u64 = 64 * 1024;
const SCOPES: [&str; 1] = ["https://www.googleapis.com/auth/cloud-platform"];

fn read(path: &Path) -> Result<Value, Error> {
    if !path.is_absolute() {
        return Err(Error::Auth);
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(rustix::fs::open(path, flags, Mode::empty()).map_err(|_| Error::Auth)?);
    let metadata = file.metadata().map_err(|_| Error::Auth)?;
    if !metadata.is_file()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || !matches!(metadata.mode() & 0o7777, 0o400 | 0o600)
        || metadata.len() > MAX_BYTES
    {
        return Err(Error::Auth);
    }
    let mut data = Zeroizing::new(Vec::new());
    let size = file
        .take(MAX_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|_| Error::Auth)?;
    if size as u64 > MAX_BYTES {
        return Err(Error::Auth);
    }
    jsonv::from_bytes(&data).map_err(|_| Error::Auth)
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
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn only_a_bounded_private_regular_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local.json");
        std::fs::write(&path, b"{}").unwrap();
        for (mode, allowed) in [(0o400, true), (0o600, true), (0o644, false), (0o660, false)] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(read(&path).is_ok(), allowed);
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(read(&link).is_err());
        assert!(read(dir.path()).is_err());
        std::fs::write(&path, " ".repeat(65_536) + "{}").unwrap();
        assert!(read(&path).is_err());
    }
}
