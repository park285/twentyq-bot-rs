use std::collections::HashSet;

use sqlitedb::Priority;
use sqlitedb::rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{Error, Store};
use crate::game::literal_key;

const PENDING: &str = include_str!("queries/synonym_unindexed.sql");
const INDEX: &str = include_str!("queries/synonym_index.sql");
const CONFLICT: &str = include_str!("queries/synonym_conflict.sql");
const TARGET: &str = include_str!("queries/synonym_target.sql");
const CANONICAL: &str = include_str!("queries/synonym_canonical.sql");
const PUT: &str = include_str!("queries/api/put_synonym.sql");
const BATCH: u16 = 256;

struct Term {
    spelling: String,
    key: String,
}

impl Term {
    fn new(spelling: String) -> Self {
        let key = literal_key(&spelling);
        Self { spelling, key }
    }
}

pub struct Registration {
    name: Term,
    aliases: Vec<Term>,
}

impl Registration {
    pub(crate) fn new(canonical: String, aliases: Vec<String>) -> Option<Self> {
        let name = Term::new(canonical);
        let aliases: Vec<_> = aliases.into_iter().map(Term::new).collect();
        let mut seen = HashSet::with_capacity(aliases.len());
        for alias in &aliases {
            if alias.key == name.key || !seen.insert(&alias.key) {
                return None;
            }
        }
        Some(Self { name, aliases })
    }

    pub(crate) fn resolve<'a>(&mut self, canonical: impl Fn(&str) -> Option<&'a str>) -> bool {
        if self
            .aliases
            .iter()
            .any(|alias| canonical(&alias.spelling).is_some())
        {
            return false;
        }
        if let Some(name) = canonical(&self.name.spelling) {
            self.name = Term::new(name.to_owned());
        }
        !crate::topics::Catalog::ambiguous_target(&self.name.key)
    }

    pub(super) fn put(&self, tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
        if tx
            .prepare_cached(TARGET)?
            .query_one([&self.name.key], |r| r.get::<_, bool>(0))?
        {
            return Err(Error::InvalidData);
        }
        let mut conflicts = tx.prepare_cached(CONFLICT)?;
        for alias in &self.aliases {
            if conflicts.query_one([&alias.key, &alias.spelling], |r| r.get::<_, bool>(0))? {
                return Err(Error::InvalidData);
            }
        }
        let stored: Option<String> = tx
            .prepare_cached(CANONICAL)?
            .query_row([&self.name.key], |r| r.get(0))
            .optional()
            .map_err(Error::stored)?;
        let name = stored.as_ref().unwrap_or(&self.name.spelling);
        let mut put = tx.prepare_cached(PUT)?;
        let mut index = tx.prepare_cached(INDEX)?;
        for alias in &self.aliases {
            put.execute(params![alias.spelling, name, now])?;
            if index.execute(params![alias.spelling, alias.key, self.name.key])? != 1 {
                return Err(Error::InvalidData);
            }
        }
        Ok(())
    }
}

struct Pending {
    alias: Term,
    name: Term,
}

fn pending(db: &Connection) -> Result<Vec<Pending>, Error> {
    db.prepare_cached(PENDING)?
        .query_map([BATCH], |r| {
            Ok(Pending {
                alias: Term::new(r.get(0)?),
                name: Term::new(r.get(1)?),
            })
        })?
        .collect::<Result<_, _>>()
        .map_err(Error::stored)
}

fn index_batch(tx: &Transaction<'_>, batch: Vec<Pending>) -> Result<(), Error> {
    let mut update = tx.prepare_cached(include_str!("queries/synonym_backfill.sql"))?;
    for item in batch {
        let changed = update.execute(params![
            item.alias.spelling,
            item.alias.key,
            item.name.key,
            item.name.spelling
        ])?;
        if changed == 0
            && tx
                .prepare_cached(include_str!("queries/synonym_pending.sql"))?
                .query_one([&item.alias.spelling, &item.name.spelling], |row| {
                    row.get::<_, bool>(0)
                })?
        {
            return Err(Error::InvalidData);
        }
    }
    Ok(())
}

impl Store {
    pub(super) async fn index_synonyms(&self) -> Result<(), Error> {
        loop {
            let batch = self.db.read(pending).await?;
            if batch.is_empty() {
                return Ok(());
            }
            self.write(Priority::Normal, move |tx, _| index_batch(tx, batch))
                .await?;
        }
    }
}

pub(super) fn validate(db: &Connection, indexed: bool) -> Result<(), Error> {
    let sql = if indexed {
        include_str!("queries/check_synonyms.sql")
    } else {
        include_str!("queries/api/all_synonyms.sql")
    };
    let mut stmt = db.prepare_cached(sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let text = |index: usize| row.get_ref(index)?.as_str().map_err(|_| Error::InvalidData);
        let alias = text(0)?;
        let name = text(1)?;
        if !indexed {
            continue;
        }
        if alias != text(2)? {
            return Err(Error::InvalidData);
        }
        if matches!(row.get_ref(3)?, sqlitedb::rusqlite::types::ValueRef::Null)
            && matches!(row.get_ref(4)?, sqlitedb::rusqlite::types::ValueRef::Null)
        {
            continue;
        }
        if literal_key(alias) != text(3)? || literal_key(name) != text(4)? {
            return Err(Error::InvalidData);
        }
    }
    Ok(())
}
