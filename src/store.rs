use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant as StdInstant, SystemTime, UNIX_EPOCH};

use sqlitedb::rusqlite::{self, Connection, OpenFlags, OptionalExtension, Transaction, params};
use sqlitedb::{Db, DbPath, Migration, Options, Priority, WriteError, WriteOptions};

mod activity;
pub(crate) mod api;
mod batch;
mod cleanup;
pub use cleanup::Cleanup;
mod commit;
pub(crate) use commit::{CommitOutcome, GameCommit, GameWriter};
mod delivery;
mod due;
mod fingerprint;
pub(crate) use delivery::Sweep;
pub use delivery::{Delivery, DeliveryPolicy, Publisher};
mod inbox;
mod message;
mod outbox;
mod queue;
pub(crate) mod replay;
pub use replay::{ExportError, ReplayExport};
mod reply_media;
mod reports;
mod snapshot;
mod statistics;
mod synonyms;
mod upgrade;
pub(crate) const ADMISSION_TIMEOUT: Duration = Duration::from_secs(10);
pub use inbox::Inbox;
pub(crate) use message::Incoming;
pub use queue::{Claim, Failure, FailurePolicy, Lifetime, QueueLimits};
#[cfg(test)]
pub(crate) mod tests;

const MIGRATIONS: &[Migration] = &[
    Migration::from_static(
        "0001_delivery.sql",
        include_str!("store/migrations/0001_delivery.sql"),
    ),
    Migration::from_static(
        "0002_game.sql",
        include_str!("store/migrations/0002_game.sql"),
    ),
    Migration::from_static(
        "0003_statistics.sql",
        include_str!("store/migrations/0003_statistics.sql"),
    ),
    Migration::from_static(
        "0004_model_boundary.sql",
        include_str!("store/migrations/0004_model_boundary.sql"),
    ),
    Migration::from_static(
        "0005_expiration.sql",
        include_str!("store/migrations/0005_expiration.sql"),
    ),
    Migration::from_static(
        "0006_api.sql",
        include_str!("store/migrations/0006_api.sql"),
    ),
    Migration::from_static(
        "0007_queue_counts.sql",
        include_str!("store/migrations/0007_queue_counts.sql"),
    ),
    Migration::from_static(
        "0008_synonym_keys.sql",
        include_str!("store/migrations/0008_synonym_keys.sql"),
    ),
    Migration::from_static(
        "0009_replay.sql",
        include_str!("store/migrations/0009_replay.sql"),
    ),
    Migration::from_static(
        "0010_replay_failures.sql",
        include_str!("store/migrations/0010_replay_failures.sql"),
    ),
    Migration::from_static(
        "0011_retire_if.sql",
        include_str!("store/migrations/0011_retire_if.sql"),
    ),
    Migration::from_static(
        "0012_waiting_admission.sql",
        include_str!("store/migrations/0012_waiting_admission.sql"),
    ),
    Migration::from_static(
        "0013_binary_storage.sql",
        include_str!("store/migrations/0013_binary_storage.sql"),
    ),
    Migration::from_static(
        "0014_scope_identity.sql",
        include_str!("store/migrations/0014_scope_identity.sql"),
    ),
    Migration::from_static(
        "0015_runtime_ownership.sql",
        include_str!("store/migrations/0015_runtime_ownership.sql"),
    ),
    Migration::from_static(
        "0016_legacy_reply_image.sql",
        include_str!("store/migrations/0016_legacy_reply_image.sql"),
    ),
];

const EMPTY: &str = include_str!("store/queries/empty.sql");
const READ_ORIGIN: &str = include_str!("store/queries/read_origin.sql");
const RECORD_ORIGIN: &str = include_str!("store/queries/record_origin.sql");

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{primary}, shutdown also failed ({shutdown})")]
    Close {
        #[source]
        primary: Box<Self>,
        shutdown: Box<Self>,
    },
    #[error("cannot open a missing or uninitialized TwentyQ store")]
    MissingOrigin,
    #[error("a fresh install requires a new database path")]
    NotEmpty,
    #[error("game database requires an absolute path outside the templates.db file family")]
    InvalidPath,
    #[error("unexpected system clock or duration")]
    Time,
    #[error("SQLite operation failed")]
    Database(#[from] sqlitedb::Error),
    #[error("SQLite group commit failed: {0}")]
    Shared(#[source] Arc<Self>),
    #[error("SQLite statement failed (extended code: {:?})", .0.sqlite_error().map(|e| e.extended_code))]
    Sql(#[from] rusqlite::Error),
    #[error("SQLite commit outcome unknown")]
    CommitUnknown(#[source] rusqlite::Error),
    #[error("write deadline elapsed before commit")]
    Expired,
    #[error("completion differs from the stored receipt")]
    CompletionConflict,
    #[error("invalid stored data")]
    InvalidData,
    #[error("missing or inconsistent message identity")]
    Identity,
    #[error("lost ownership of the work")]
    Fenced,
    #[error("game state changed during preparation")]
    Stale,
    #[error("SQLite WAL requires writable recovery before read-only inspection")]
    WalRecoveryRequired,
}

impl Error {
    fn stored(source: rusqlite::Error) -> Self {
        match source {
            rusqlite::Error::Utf8Error(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::FromSqlConversionFailure(..) => Self::InvalidData,
            other => Self::Sql(other),
        }
    }

    fn is_row_constraint(&self) -> bool {
        use rusqlite::ffi;
        matches!(self, Self::Sql(error) if error.sqlite_error().is_some_and(|e| matches!(
            e.extended_code.get(),
            ffi::SQLITE_CONSTRAINT_PRIMARYKEY | ffi::SQLITE_CONSTRAINT_UNIQUE
                | ffi::SQLITE_CONSTRAINT_NOTNULL | ffi::SQLITE_CONSTRAINT_CHECK
        )))
    }

    pub(crate) fn commit_unknown(&self) -> bool {
        match self {
            Self::Shared(err) => err.commit_unknown(),
            Self::CommitUnknown(_) => true,
            _ => false,
        }
    }

    pub(crate) fn is_fenced(&self) -> bool {
        match self {
            Self::Shared(err) => err.is_fenced(),
            Self::Fenced => true,
            _ => false,
        }
    }

    pub(crate) fn is_fenced_or_stale(&self) -> bool {
        match self {
            Self::Shared(err) => err.is_fenced_or_stale(),
            Self::Fenced | Self::Stale => true,
            _ => false,
        }
    }

    pub(crate) fn is_contention(&self) -> bool {
        match self {
            Self::Shared(err) => err.is_contention(),
            Self::Expired | Self::Database(sqlitedb::Error::Deadline) => true,
            Self::Sql(source) | Self::Database(sqlitedb::Error::Sqlite { source, .. }) => matches!(
                source.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
            ),
            _ => false,
        }
    }
}

impl From<WriteError<Self>> for Error {
    fn from(error: WriteError<Self>) -> Self {
        match error {
            WriteError::NotStarted(err) | WriteError::RolledBack(err) => Self::Database(err),
            WriteError::Aborted(err) => err,
            WriteError::Expired => Self::Expired,
            WriteError::CommitUnknown(err) => Self::CommitUnknown(err),
        }
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Origin {
    Fresh,
    Imported,
}

pub struct Store {
    pub(crate) activity: activity::Activity,
    db: Db,
    clock: Clock,
    pub(crate) write_tasks: tokio_util::task::TaskTracker,
}

#[derive(Clone, Copy)]
struct Anchor {
    wall: i64,
    at: StdInstant,
}

#[derive(Clone)]
struct Clock {
    read: fn() -> SystemTime,
    mono: fn() -> StdInstant,
    anchor: Arc<Mutex<Option<Anchor>>>,
    #[cfg(test)]
    millis: Arc<std::sync::atomic::AtomicI64>,
}

impl Clock {
    fn system() -> Self {
        Self {
            read: SystemTime::now,
            mono: StdInstant::now,
            anchor: Arc::default(),
            #[cfg(test)]
            millis: Arc::default(),
        }
    }

    fn now(&self) -> Result<i64, Error> {
        #[cfg(test)]
        {
            let now = self.millis.load(std::sync::atomic::Ordering::Relaxed);
            if now > 0 {
                return Ok(now);
            }
        }
        let elapsed = (self.read)()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Time)?;
        let wall = i64::try_from(elapsed.as_millis()).map_err(|_| Error::Time)?;
        let at = (self.mono)();
        let mut guard = self
            .anchor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = match *guard {
            None => {
                *guard = Some(Anchor { wall, at });
                wall
            }
            Some(prev) => Self::advance(&mut guard, prev, wall, at)?,
        };
        Ok(now)
    }

    fn advance(
        guard: &mut Option<Anchor>,
        prev: Anchor,
        wall: i64,
        at: StdInstant,
    ) -> Result<i64, Error> {
        let delta = i64::try_from(at.saturating_duration_since(prev.at).as_millis())
            .map_err(|_| Error::Time)?;
        let stepped = prev.wall.checked_add(delta).ok_or(Error::Time)?;
        if wall > stepped {
            *guard = Some(Anchor { wall, at });
            Ok(wall)
        } else if delta > 0 {
            let step = Duration::from_millis(u64::try_from(delta).map_err(|_| Error::Time)?);
            *guard = Some(Anchor {
                wall: stepped,
                at: prev.at.checked_add(step).unwrap_or(at),
            });
            Ok(stepped)
        } else {
            Ok(prev.wall)
        }
    }
}

fn settlement(timeout: Duration) -> Result<WriteOptions, Error> {
    let end = tokio::time::Instant::now()
        .checked_add(timeout)
        .ok_or(Error::Time)?;
    Ok(WriteOptions {
        priority: Priority::High,
        deadline: Some(end),
    })
}

fn deadline(now: i64, ttl: Duration) -> Result<i64, Error> {
    let millis = i64::try_from(ttl.as_millis()).map_err(|_| Error::Time)?;
    if millis == 0 {
        return Err(Error::Time);
    }
    now.checked_add(millis).ok_or(Error::Time)
}

impl Store {
    pub async fn create(path: &Path) -> Result<Self, Error> {
        let store = Self::new_target(path).await?;
        let result = store
            .write(Priority::Normal, |tx, clock| {
                tx.execute(
                    RECORD_ORIGIN,
                    params!["fresh", Option::<&str>::None, clock.now()?],
                )?;
                Ok(())
            })
            .await;
        store.finish_open(result).await
    }

    async fn new_target(path: &Path) -> Result<Self, Error> {
        if !matches!(path.symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(Error::NotEmpty);
        }
        let store = Self::connect(path).await?;
        let result = async {
            let empty = store
                .db
                .read(|conn| -> Result<bool, Error> {
                    Ok(conn.query_row(EMPTY, [], |row| row.get(0))?)
                })
                .await?;
            if !empty {
                return Err(Error::NotEmpty);
            }
            store.db.migrate(MIGRATIONS).await?;
            Ok(())
        }
        .await;
        store.finish_open(result).await
    }

    pub async fn open(path: &Path) -> Result<Self, Error> {
        if !path.is_file() {
            return Err(Error::MissingOrigin);
        }
        let store = Self::connect(path).await?;
        let result = async {
            store.origin().await?;
            store.db.migrate(MIGRATIONS).await?;
            store.write(Priority::Normal, upgrade::apply).await?;
            store.index_synonyms().await?;
            Ok(())
        }
        .await;
        store.finish_open(result).await
    }

    async fn connect(path: &Path) -> Result<Self, Error> {
        if !crate::message_templates::valid_game_path(path) {
            return Err(Error::InvalidPath);
        }
        Ok(Self {
            activity: activity::Activity::default(),
            write_tasks: tokio_util::task::TaskTracker::new(),
            db: Db::open(DbPath::try_from(path)?, Options::default()).await?,
            clock: Clock::system(),
        })
    }

    async fn finish_open(self, result: Result<(), Error>) -> Result<Self, Error> {
        if let Err(error) = result {
            if let Err(close) = self.close().await {
                return Err(Error::Close {
                    primary: Box::new(error),
                    shutdown: Box::new(close),
                });
            }
            return Err(error);
        }
        Ok(self)
    }

    pub async fn origin(&self) -> Result<Origin, Error> {
        self.db.read(read_origin).await
    }

    pub async fn inspect(path: &Path) -> Result<Origin, Error> {
        Self::inspect_with_prefix(path, crate::command::DEFAULT_PREFIX).await
    }

    pub async fn inspect_with_prefix(path: &Path, prefix: &str) -> Result<Origin, Error> {
        if !crate::message_templates::independent_files(path) {
            return Err(Error::InvalidPath);
        }
        if !path.is_file() {
            return Err(Error::MissingOrigin);
        }
        let path = path.to_owned();
        let prefix = prefix.to_owned();
        let now = Clock::system().now()?;
        tokio::task::spawn_blocking(move || {
            let has_sidecar =
                sidecar_non_empty(&path, "-wal") || sidecar_non_empty(&path, "-journal");
            match open_inspect(&path, false, now, &prefix) {
                Ok(origin) => Ok(origin),
                Err(Error::Sql(err)) if is_readonly_open(&err) && has_sidecar => {
                    Err(Error::WalRecoveryRequired)
                }
                Err(Error::Sql(err)) if is_readonly_open(&err) && !has_sidecar => {
                    open_inspect(&path, true, now, &prefix)
                }
                Err(err) => Err(err),
            }
        })
        .await
        .map_err(|_| Error::InvalidData)?
    }

    pub async fn check(&self) -> Result<Origin, Error> {
        self.check_with_prefix(crate::command::DEFAULT_PREFIX).await
    }

    pub async fn check_with_prefix(&self, prefix: &str) -> Result<Origin, Error> {
        let prefix = prefix.to_owned();
        let now = self.now()?;
        self.db
            .read(move |db| check_connection(db, now, &prefix))
            .await
    }

    pub async fn close(&self) -> Result<(), Error> {
        Ok(self.db.close().await?)
    }

    async fn write<T: Send + 'static>(
        &self,
        priority: Priority,
        apply: impl FnOnce(&Transaction<'_>, &Clock) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        self.write_with(
            WriteOptions {
                priority,
                deadline: None,
            },
            apply,
        )
        .await
    }

    async fn write_with<T: Send + 'static>(
        &self,
        options: WriteOptions,
        apply: impl FnOnce(&Transaction<'_>, &Clock) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let clock = self.clock.clone();
        Ok(self.db.write(options, move |tx| apply(tx, &clock)).await?)
    }
}

impl Store {
    pub(crate) fn now(&self) -> Result<i64, Error> {
        self.clock.now()
    }
}

fn read_origin(conn: &Connection) -> Result<Origin, Error> {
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

fn sidecar_non_empty(path: &Path, suffix: &str) -> bool {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    Path::new(&name).metadata().is_ok_and(|meta| meta.len() > 0)
}

fn is_readonly_open(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ReadOnly | rusqlite::ErrorCode::CannotOpen)
    )
}

fn immutable_uri(path: &Path) -> Result<String, Error> {
    let raw = path.to_str().ok_or(Error::InvalidData)?;
    let encoded = raw
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    Ok(format!("file:{encoded}?mode=ro&immutable=1"))
}

fn open_inspect(path: &Path, immutable: bool, now: i64, prefix: &str) -> Result<Origin, Error> {
    check_connection(&read_only(path, immutable)?, now, prefix)
}

fn read_only(path: &Path, immutable: bool) -> Result<Connection, Error> {
    let conn = if immutable {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI;
        Connection::open_with_flags(immutable_uri(path)?, flags)?
    } else {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        Connection::open_with_flags(path, flags)?
    };
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA query_only = 1; PRAGMA temp_store = memory;")?;
    Ok(conn)
}

struct VerifiedSchema {
    indexed: bool,
    notices: delivery::NoticeSchema,
}

fn verify_migrations(tx: &Transaction<'_>) -> Result<VerifiedSchema, Error> {
    use aws_lc_rs::digest::{SHA256, digest};

    let exists: bool = tx.query_one(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sqlitedb_migrations')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(Error::InvalidData);
    }
    let mut stmt =
        tx.prepare("SELECT version, name, sha256 FROM sqlitedb_migrations ORDER BY version")?;
    let applied = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let schema = verify_schema(tx, applied.len())?;
    for ((version, name, sum), (expected, migration)) in
        applied.iter().zip((1_i64..).zip(MIGRATIONS))
    {
        if *version != expected
            || name != migration.name.as_ref()
            || sum.as_slice() != digest(&SHA256, migration.sql.as_bytes()).as_ref()
        {
            return Err(Error::InvalidData);
        }
    }
    Ok(schema)
}

fn verify_schema(tx: &Transaction<'_>, version: usize) -> Result<VerifiedSchema, Error> {
    let indexed = tx.table_exists(None, "twentyq_synonym_keys")?;
    let replay = tx.table_exists(None, "game_replay_transcripts")?;
    let failures = tx.table_exists(None, "game_replay_failures")?;
    let legacy_if: bool = tx.query_one(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('iris_webhook_inbox') WHERE name = 'legacy_if')",
        [],
        |row| row.get(0),
    )?;
    let waiting = tx.table_exists(None, "game_waiting_admission")?;
    let binary = tx.table_exists(None, "game_reply_media")?;
    if waiting != (version >= 12)
        || binary != (version >= 13)
        || (binary && !upgrade::ready(tx)?)
        || (version >= 14 && !upgrade::keys_checked(tx)?)
        || tx.table_exists(None, "game_runtime_scope_owners")? != (version >= 15)
        || !matches!(
            (version, indexed, replay, failures, legacy_if),
            (7, false, false, false, false)
                | (8, true, false, false, false)
                | (9, true, true, false, false)
                | (10, true, true, true, false)
                | (11..=16, true, true, true, true)
        )
    {
        return Err(Error::InvalidData);
    }
    let notices = if binary {
        reply_media::ensure_converted(tx)?;
        delivery::NoticeSchema::Binary
    } else if waiting {
        delivery::NoticeSchema::Published
    } else if legacy_if {
        delivery::NoticeSchema::SingleQuestion
    } else {
        delivery::NoticeSchema::Conditional
    };
    Ok(VerifiedSchema { indexed, notices })
}

fn quick_check_ok(tx: &Transaction<'_>) -> Result<bool, Error> {
    let mut stmt = tx.prepare("PRAGMA quick_check")?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows.len() == 1 && rows[0] == "ok")
}

fn validate_games(tx: &Transaction<'_>, now: i64, binary: bool) -> Result<(), Error> {
    if tx.query_one(
        include_str!("store/queries/check_attempts.sql"),
        [i64::from(u32::MAX)],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(Error::InvalidData);
    }
    let mut sessions = tx.prepare(include_str!("store/queries/check_sessions.sql"))?;
    let mut rows = sessions.query([now])?;
    while let Some(row) = rows.next()? {
        let scope = row.get_ref(0)?.as_str().map_err(|_| Error::InvalidData)?;
        snapshot::state(tx, scope, "", now)?.ok_or(Error::InvalidData)?;
    }
    let mut pending = tx.prepare(include_str!("store/queries/check_pending.sql"))?;
    let mut rows = pending.query([])?;
    while let Some(row) = rows.next()? {
        let scope = row.get_ref(0)?.as_str().map_err(|_| Error::InvalidData)?;
        let payload = row.get_ref(2)?.as_str().map_err(|_| Error::InvalidData)?;
        let converted;
        let scope = if binary {
            scope
        } else {
            converted = upgrade::pending_id(scope, payload)?;
            &converted
        };
        queue::Pending::decode(scope, row.get(1).map_err(Error::stored)?, payload)?;
    }
    Ok(())
}

fn check_connection(db: &Connection, now: i64, prefix: &str) -> Result<Origin, Error> {
    let tx = db.unchecked_transaction()?;
    let origin = read_origin(&tx)?;
    let schema = verify_migrations(&tx)?;
    if !quick_check_ok(&tx)?
        || tx.prepare("PRAGMA foreign_key_check")?.exists([])?
        || !tx.query_one(
            include_str!("store/queries/check_queue_counts.sql"),
            [],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(Error::InvalidData);
    }
    statistics::validate(&tx)?;
    delivery::validate_pending(&tx, now, prefix, schema.notices)?;
    synonyms::validate(&tx, schema.indexed)?;
    validate_games(&tx, now, schema.notices == delivery::NoticeSchema::Binary)?;
    tx.commit()?;
    Ok(origin)
}
