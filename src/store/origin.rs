use std::path::Path;
use std::time::Duration;

use sqlitedb::Migration;
use sqlitedb::rusqlite::{self, Connection, OpenFlags, OptionalExtension, Transaction};

use super::error::Error;

pub(super) const MIGRATIONS: &[Migration] = &[
    Migration::from_static(
        "0001_delivery.sql",
        include_str!("migrations/0001_delivery.sql"),
    ),
    Migration::from_static("0002_game.sql", include_str!("migrations/0002_game.sql")),
    Migration::from_static(
        "0003_statistics.sql",
        include_str!("migrations/0003_statistics.sql"),
    ),
    Migration::from_static(
        "0004_model_boundary.sql",
        include_str!("migrations/0004_model_boundary.sql"),
    ),
    Migration::from_static(
        "0005_expiration.sql",
        include_str!("migrations/0005_expiration.sql"),
    ),
    Migration::from_static("0006_api.sql", include_str!("migrations/0006_api.sql")),
    Migration::from_static(
        "0007_queue_counts.sql",
        include_str!("migrations/0007_queue_counts.sql"),
    ),
    Migration::from_static(
        "0008_synonym_keys.sql",
        include_str!("migrations/0008_synonym_keys.sql"),
    ),
    Migration::from_static(
        "0009_replay.sql",
        include_str!("migrations/0009_replay.sql"),
    ),
    Migration::from_static(
        "0010_replay_failures.sql",
        include_str!("migrations/0010_replay_failures.sql"),
    ),
    Migration::from_static(
        "0011_retire_if.sql",
        include_str!("migrations/0011_retire_if.sql"),
    ),
    Migration::from_static(
        "0012_waiting_admission.sql",
        include_str!("migrations/0012_waiting_admission.sql"),
    ),
    Migration::from_static(
        "0013_binary_storage.sql",
        include_str!("migrations/0013_binary_storage.sql"),
    ),
    Migration::from_static(
        "0014_scope_identity.sql",
        include_str!("migrations/0014_scope_identity.sql"),
    ),
    Migration::from_static(
        "0015_runtime_ownership.sql",
        include_str!("migrations/0015_runtime_ownership.sql"),
    ),
    Migration::from_static(
        "0016_legacy_reply_image.sql",
        include_str!("migrations/0016_legacy_reply_image.sql"),
    ),
    Migration::from_static(
        "0017_drop_unused_runtime_tables.sql",
        include_str!("migrations/0017_drop_unused_runtime_tables.sql"),
    ),
];

pub(super) const CONVERTED_SCHEMA: i64 = 16;

pub(super) const EMPTY: &str = include_str!("queries/empty.sql");

pub(super) const READ_ORIGIN: &str = include_str!("queries/read_origin.sql");

pub(super) const RECORD_ORIGIN: &str = include_str!("queries/record_origin.sql");

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Origin {
    Fresh,
    Imported,
}

pub(super) fn regular_file(path: &Path) -> Result<bool, Error> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(Error::Inspect(error)),
    }
}

pub(super) fn read_origin(conn: &Connection) -> Result<Origin, Error> {
    let exists: bool = conn.query_one(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'twentyq_state_origin')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(Error::MissingOrigin);
    }
    let disposition = conn
        .query_row(READ_ORIGIN, [], |row| row.get::<_, String>(0))
        .optional()?;
    match disposition.as_deref() {
        Some("fresh") => Ok(Origin::Fresh),
        Some("imported") => Ok(Origin::Imported),
        _ => Err(Error::MissingOrigin),
    }
}

pub(super) fn sidecar_non_empty(path: &Path, suffix: &str) -> bool {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    Path::new(&name).metadata().is_ok_and(|meta| meta.len() > 0)
}

pub(super) fn is_readonly_open(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ReadOnly | rusqlite::ErrorCode::CannotOpen)
    )
}

pub(super) fn read_only(path: &Path) -> Result<Connection, Error> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA query_only = 1; PRAGMA temp_store = memory;")?;
    Ok(conn)
}

pub(super) fn require_converted(db: &Connection) -> Result<(), Error> {
    if !db.table_exists(None, "sqlitedb_migrations")? {
        return Err(Error::InvalidData);
    }
    let version: i64 = db.query_one(
        "SELECT coalesce(max(version), 0) FROM sqlitedb_migrations",
        [],
        |row| row.get(0),
    )?;
    if version < CONVERTED_SCHEMA
        || db.query_one(include_str!("queries/unconverted.sql"), [], |row| {
            row.get(0)
        })?
    {
        return Err(Error::Unconverted);
    }
    Ok(())
}

pub(super) fn verify_migrations(tx: &Transaction<'_>) -> Result<(), Error> {
    require_converted(tx)?;
    sqlitedb::verify_migrations(tx, MIGRATIONS).map_err(|error| match error {
        sqlitedb::Error::MigrationDrift { .. } | sqlitedb::Error::UnknownMigration { .. } => {
            Error::InvalidData
        }
        other => other.into(),
    })?;
    Ok(())
}
