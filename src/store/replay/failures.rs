use super::export::{ExportError, RETENTION, playable, valid_hash, write_rows};
use crate::store::{
    clock::{Clock, deadline},
    error::Error,
};
pub use crate::turn::FailedProperty;
use sqlitedb::rusqlite::{Transaction, params};
use std::io::Write;

impl FailedProperty {
    pub(crate) fn save(&self, tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
        let data = serde_json::to_string(self).map_err(|_| Error::InvalidData)?;
        tx.execute(
            include_str!("../queries/save_replay_failure.sql"),
            params![data, deadline(now, RETENTION)?],
        )?;
        Ok(())
    }

    fn valid_history(&self) -> bool {
        let Some(items) = &self.history else {
            return self.after > 0;
        };
        let mut seen = std::collections::HashSet::new();
        seen.insert(crate::game::equality_key(&self.question));
        items.len() == self.after
            && items
                .iter()
                .all(|(q, _)| playable(q) && seen.insert(crate::game::equality_key(q)))
    }

    pub(in crate::store) fn read(data: &str) -> Result<Self, Error> {
        let mut entry: Self = jsonv::from_str(data).map_err(|_| Error::InvalidData)?;
        if !valid_hash(&entry.topic_sha256)
            || !playable(&entry.question)
            || entry.after >= crate::game::MAX_QUESTIONS
            || !entry.valid_history()
            || !entry.failure_v1.valid()
        {
            return Err(Error::InvalidData);
        }
        if let Some(topic) = entry.generated_topic_v1 {
            entry.generated_topic_v1 = topic
                .validated(entry.category, &entry.topic_sha256, true)
                .map_err(|_| Error::InvalidData)?;
        }
        Ok(entry)
    }
}

pub(super) fn export(
    tx: &Transaction<'_>,
    writer: &mut impl Write,
) -> Result<(usize, usize), ExportError> {
    let mut stmt = tx
        .prepare(include_str!("../queries/export_failures.sql"))
        .map_err(Error::from)?;
    let mut rows = stmt.query([Clock::system().now()?]).map_err(Error::from)?;
    write_rows(
        &mut rows,
        writer,
        |row| FailedProperty::read(&row.get::<_, String>(0)?),
        ExportError::NoFailures,
    )
}
