use icu_normalizer::ComposingNormalizerBorrowed;
use sqlitedb::rusqlite::{Connection, Row};

use super::{Error, Page, list, rows};
use crate::game::literal_key;

fn field<'a>(row: &'a Row<'_>, column: usize) -> Result<&'a str, Error> {
    row.get_ref(column)?
        .as_str()
        .map_err(|_| Error::InvalidData)
}

fn folded(value: &str) -> String {
    ComposingNormalizerBorrowed::new_nfkc()
        .normalize(value)
        .to_lowercase()
}

impl Page {
    pub(super) fn synonyms(
        self,
        db: &Connection,
        query: &str,
    ) -> Result<Vec<rows::Synonym>, Error> {
        if query.is_empty() {
            let items = list(
                db,
                include_str!("../queries/api/synonyms.sql"),
                self.args(),
                rows::synonym,
            )?;
            return Ok(items);
        }
        let needle = folded(query);
        let key = literal_key(query);
        let matches = |text: &str| {
            text.contains(query)
                || (!needle.is_empty() && folded(text).contains(&needle))
                || (!key.is_empty() && literal_key(text).contains(&key))
        };
        let mut statement = db.prepare_cached(include_str!("../queries/api/synonyms.sql"))?;
        let mut rows = statement.query([-1, 0])?;
        let mut skip = self.offset;
        let limit = usize::try_from(self.limit).unwrap_or(0);
        let mut items = Vec::new();
        while items.len() < limit
            && let Some(row) = rows.next()?
        {
            if !matches(field(row, 0)?) && !matches(field(row, 1)?) {
                continue;
            }
            if skip > 0 {
                skip -= 1;
            } else {
                items.push(rows::synonym(row)?);
            }
        }
        Ok(items)
    }
}
