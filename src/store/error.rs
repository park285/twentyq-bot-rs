use std::sync::Arc;

use sqlitedb::WriteError;
use sqlitedb::rusqlite;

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
    #[error("cannot inspect the TwentyQ store path: {0}")]
    Inspect(#[source] std::io::Error),
    #[error(
        "this store needs a conversion that ended with TwentyQ 0.1.27, start that version first"
    )]
    Unconverted,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    CommitUnknown,
    Fenced,
    Stale,
    Contention,
    Other,
}

impl Error {
    pub(super) fn stored(source: rusqlite::Error) -> Self {
        match source {
            rusqlite::Error::Utf8Error(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::FromSqlConversionFailure(..) => Self::InvalidData,
            other => Self::Sql(other),
        }
    }

    pub(super) fn is_row_constraint(&self) -> bool {
        use rusqlite::ffi;
        matches!(self, Self::Sql(error) if error.sqlite_error().is_some_and(|e| matches!(
            e.extended_code.get(),
            ffi::SQLITE_CONSTRAINT_PRIMARYKEY | ffi::SQLITE_CONSTRAINT_UNIQUE
                | ffi::SQLITE_CONSTRAINT_NOTNULL | ffi::SQLITE_CONSTRAINT_CHECK
        )))
    }

    fn class(&self) -> Class {
        match self {
            Self::Shared(error) => error.class(),
            Self::CommitUnknown(_) => Class::CommitUnknown,
            Self::Fenced => Class::Fenced,
            Self::Stale => Class::Stale,
            Self::Expired | Self::Database(sqlitedb::Error::Deadline) => Class::Contention,
            Self::Sql(source) | Self::Database(sqlitedb::Error::Sqlite { source, .. })
                if busy(source) =>
            {
                Class::Contention
            }
            Self::Close { .. }
            | Self::MissingOrigin
            | Self::Inspect(_)
            | Self::Unconverted
            | Self::NotEmpty
            | Self::InvalidPath
            | Self::Time
            | Self::Database(_)
            | Self::Sql(_)
            | Self::CompletionConflict
            | Self::InvalidData
            | Self::Identity
            | Self::WalRecoveryRequired => Class::Other,
        }
    }

    pub(crate) fn commit_unknown(&self) -> bool {
        self.class() == Class::CommitUnknown
    }

    pub(crate) fn is_fenced(&self) -> bool {
        self.class() == Class::Fenced
    }

    pub(crate) fn is_fenced_or_stale(&self) -> bool {
        matches!(self.class(), Class::Fenced | Class::Stale)
    }

    pub(crate) fn is_contention(&self) -> bool {
        self.class() == Class::Contention
    }
}

fn busy(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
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
