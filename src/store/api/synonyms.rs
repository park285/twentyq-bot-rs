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
        let matches = |text: &str, indexed_key: &str| {
            text.contains(query)
                || (!key.is_empty()
                    && if indexed_key.is_empty() {
                        literal_key(text).contains(&key)
                    } else {
                        indexed_key.contains(&key)
                    })
                || (!needle.is_empty() && folded(text).contains(&needle))
        };
        let mut statement =
            db.prepare_cached(include_str!("../queries/api/synonyms_search.sql"))?;
        let mut rows = statement.query([])?;
        let mut skip = self.offset;
        let limit = usize::try_from(self.limit).unwrap_or(0);
        let mut items = Vec::new();
        while items.len() < limit
            && let Some(row) = rows.next()?
        {
            if !matches(field(row, 0)?, field(row, 3)?) && !matches(field(row, 1)?, field(row, 4)?)
            {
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
