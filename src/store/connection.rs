use std::path::Path;
use std::time::Duration;

use sqlitedb::rusqlite::{Transaction, params};
use sqlitedb::{Db, DbPath, Options, Priority, WriteOptions};

use super::activity;
use super::clock::Clock;
use super::error::Error;
use super::origin::{
    EMPTY, MIGRATIONS, Origin, RECORD_ORIGIN, read_origin, regular_file, require_converted,
};

pub struct Store {
    pub(crate) activity: activity::Activity,
    pub(super) db: Db,
    pub(super) clock: Clock,
    pub(crate) write_tasks: tokio_util::task::TaskTracker,
}

pub(super) fn settlement(timeout: Duration) -> Result<WriteOptions, Error> {
    let end = tokio::time::Instant::now()
        .checked_add(timeout)
        .ok_or(Error::Time)?;
    Ok(WriteOptions {
        priority: Priority::High,
        deadline: Some(end),
    })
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
        if !regular_file(path)? {
            return Err(Error::MissingOrigin);
        }
        let store = Self::connect(path).await?;
        let result = async {
            store.origin().await?;
            store.db.read(require_converted).await?;
            store.db.migrate(MIGRATIONS).await?;
            Ok(())
        }
        .await;
        store.finish_open(result).await
    }

    pub(super) async fn connect(path: &Path) -> Result<Self, Error> {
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

    pub async fn close(&self) -> Result<(), Error> {
        Ok(self.db.close().await?)
    }

    pub(super) async fn write<T: Send + 'static>(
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

    pub(super) async fn write_with<T: Send + 'static>(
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
