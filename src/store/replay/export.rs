use std::io::Write;
use std::time::Duration;

use serde::Serialize;
use sqlitedb::rusqlite::Row;

use super::super::error::Error;

pub(super) const RETENTION: Duration = Duration::from_hours(21 * 24);

pub(super) fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn playable(text: &str) -> bool {
    !text.trim().is_empty()
        && text.trim() == text
        && !text.contains('\n')
        && !crate::guard::blocks(text)
        && matches!(
            crate::command::Question::parse(text),
            crate::command::Question::Property(_)
        )
        && crate::command::Question::Property(text)
            .checked_body(|_| false, None)
            .is_some()
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("cannot read replay snapshot: {0}")]
    Snapshot(#[from] Error),
    #[error("cannot write replay file: {0}")]
    File(#[from] std::io::Error),
    #[error("cannot resolve replay snapshot: {0}")]
    Resolve(#[source] std::io::Error),
    #[error("no eligible failed questions (skipped {0})")]
    NoFailures(usize),
    #[error("no eligible games (skipped {0})")]
    Empty(usize),
}

pub(super) fn write_rows<T: Serialize>(
    rows: &mut sqlitedb::rusqlite::Rows<'_>,
    writer: &mut impl Write,
    mut read: impl FnMut(&Row<'_>) -> Result<T, Error>,
    empty: fn(usize) -> ExportError,
) -> Result<(usize, usize), ExportError> {
    let mut written = 0;
    let mut skipped = 0;
    while let Some(row) = rows.next().map_err(Error::from)? {
        let entry = match read(row) {
            Ok(value) => value,
            Err(Error::InvalidData) => {
                skipped += 1;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let json = serde_json::to_string(&entry).map_err(|_| Error::InvalidData)?;
        writeln!(writer, "{json}")?;
        written += 1;
    }
    if written == 0 {
        return Err(empty(skipped));
    }
    Ok((written, skipped))
}
