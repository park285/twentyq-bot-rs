use std::path::Path;

use sqlitedb::rusqlite::{Connection, Transaction};

use super::clock::Clock;
use super::connection::Store;
use super::error::Error;
use super::origin::{
    Origin, is_readonly_open, read_only, read_origin, regular_file, sidecar_non_empty,
    verify_migrations,
};
use super::{delivery, snapshot, statistics, synonyms};

pub(super) fn quick_check_ok(tx: &Transaction<'_>) -> Result<bool, Error> {
    let mut stmt = tx.prepare("PRAGMA quick_check")?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows.len() == 1 && rows[0] == "ok")
}

pub(super) fn validate_games(tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
    if tx.query_one(
        include_str!("queries/check_attempts.sql"),
        [i64::from(u32::MAX)],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(Error::InvalidData);
    }
    let mut sessions = tx.prepare(include_str!("queries/check_sessions.sql"))?;
    let mut rows = sessions.query([now])?;
    while let Some(row) = rows.next()? {
        let scope = row.get_ref(0)?.as_str().map_err(|_| Error::InvalidData)?;
        snapshot::state(tx, scope, "", now)?.ok_or(Error::InvalidData)?;
    }
    Ok(())
}

pub(super) fn check_connection(db: &Connection, now: i64) -> Result<Origin, Error> {
    let tx = db.unchecked_transaction()?;
    let origin = read_origin(&tx)?;
    verify_migrations(&tx)?;
    if !quick_check_ok(&tx)?
        || tx.prepare("PRAGMA foreign_key_check")?.exists([])?
        || !tx.query_one(include_str!("queries/check_queue_counts.sql"), [], |r| {
            r.get::<_, bool>(0)
        })?
    {
        return Err(Error::InvalidData);
    }
    statistics::validate(&tx)?;
    delivery::validate_pending(&tx, now)?;
    synonyms::validate(&tx)?;
    validate_games(&tx, now)?;
    tx.commit()?;
    Ok(origin)
}

impl Store {
    pub async fn inspect(path: &Path) -> Result<Origin, Error> {
        if !crate::message_templates::independent_files(path) {
            return Err(Error::InvalidPath);
        }
        if !regular_file(path)? {
            return Err(Error::MissingOrigin);
        }
        let path = path.to_owned();
        let now = Clock::system().now()?;
        tokio::task::spawn_blocking(move || {
            let has_sidecar =
                sidecar_non_empty(&path, "-wal") || sidecar_non_empty(&path, "-journal");
            match read_only(&path).and_then(|db| check_connection(&db, now)) {
                Err(Error::Sql(err)) if is_readonly_open(&err) => {
                    if has_sidecar {
                        Err(Error::WalRecoveryRequired)
                    } else {
                        check_connection(&sqlitedb::open_immutable(&path)?, now)
                    }
                }
                result => result,
            }
        })
        .await
        .map_err(|_| Error::InvalidData)?
    }

    pub async fn check(&self) -> Result<Origin, Error> {
        let now = self.now()?;
        self.db.read(move |db| check_connection(db, now)).await
    }
}
