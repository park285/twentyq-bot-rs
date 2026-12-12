use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sqlitedb::rusqlite::{self, OptionalExtension, Transaction, params};
use sqlitedb::{Db, DbPath, Migration, Options, Priority, WriteError, WriteOptions};

mod activity;
pub(crate) mod api;
mod batch;
mod cleanup;
pub use cleanup::Cleanup;
mod commit;
pub(crate) use commit::{CommitOutcome, GameCommit, GameWriter};
mod delivery;
pub(crate) use delivery::Sweep;
pub use delivery::{Delivery, DeliveryPolicy, Publisher};
mod import;
mod inbox;
pub use import::ImportReport;
mod message;
mod outbox;
mod queue;
mod reports;
mod snapshot;
mod statistics;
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
    #[error("invalid or incomplete TwentyQ PostgreSQL snapshot")]
    Snapshot,
    #[error("a fresh install requires a new database path")]
    NotEmpty,
    #[error("unexpected system clock or duration")]
    Time,
    #[error("SQLite operation failed")]
    Database(#[from] sqlitedb::Error),
    #[error("SQLite group commit failed")]
    Shared(#[source] std::sync::Arc<Self>),
    #[error("SQLite statement failed")]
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
}

impl Error {
    pub(crate) fn commit_unknown(&self) -> bool {
        match self {
            Self::Shared(err) => err.commit_unknown(),
            Self::CommitUnknown(_) => true,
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

#[derive(Clone)]
struct Clock {
    read: fn() -> SystemTime,
    #[cfg(test)]
    millis: std::sync::Arc<std::sync::atomic::AtomicI64>,
}

impl Clock {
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
        i64::try_from(elapsed.as_millis()).map_err(|_| Error::Time)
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
        if path.try_exists().map_err(|_| Error::NotEmpty)? {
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
            Ok(())
        }
        .await;
        store.finish_open(result).await
    }

    async fn connect(path: &Path) -> Result<Self, Error> {
        Ok(Self {
            activity: activity::Activity::default(),
            write_tasks: tokio_util::task::TaskTracker::new(),
            db: Db::open(DbPath::try_from(path)?, Options::default()).await?,
            clock: Clock {
                read: SystemTime::now,
                #[cfg(test)]
                millis: std::sync::Arc::default(),
            },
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
        self.db
            .read(|conn| {
                let disposition = conn
                    .query_row(READ_ORIGIN, [], |row| row.get::<_, String>(0))
                    .optional()?;
                match disposition.as_deref() {
                    Some("fresh") => Ok(Origin::Fresh),
                    Some("imported") => Ok(Origin::Imported),
                    _ => Err(Error::MissingOrigin),
                }
            })
            .await
    }

    pub async fn check(&self) -> Result<Origin, Error> {
        let origin = self.origin().await?;
        self.db.read(statistics::validate).await?;
        Ok(origin)
    }

    pub async fn close(self) -> Result<(), Error> {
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
