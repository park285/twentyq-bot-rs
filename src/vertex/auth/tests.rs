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

#[test]
fn a_rejected_credentials_file_names_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.json");
    std::fs::write(&path, b"{}").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        read(&path).unwrap_err().to_string(),
        "Vertex credentials file rejected: secret file has insecure permissions 0644"
    );
    let missing = read(&dir.path().join("absent.json"))
        .unwrap_err()
        .to_string();
    assert!(
        missing.starts_with("Vertex credentials file rejected: cannot open secret file: "),
        "{missing}"
    );
}
