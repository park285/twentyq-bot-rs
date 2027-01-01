use std::collections::HashSet;

use sqlitedb::rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{connection::Store, error::Error};
use crate::game::{literal_collision, literal_key, literal_target_prefixes};
use crate::topics::Catalog;

const INDEX: &str = include_str!("queries/synonym_index.sql");
const CONFLICT: &str = include_str!("queries/synonym_conflict.sql");
const TARGET: &str = include_str!("queries/synonym_target.sql");
const CANDIDATES: &str = include_str!("queries/alias_candidates.sql");
const CANONICAL: &str = include_str!("queries/synonym_canonical.sql");
const PUT: &str = include_str!("queries/api/put_synonym.sql");

fn registered_alias(db: &Connection, key: &str) -> Result<bool, Error> {
    Ok(db
        .prepare_cached(TARGET)?
        .query_one([key], |row| row.get(0))?)
}

fn matching_alias(
    db: &Connection,
    key: &str,
    mut matches: impl FnMut(&str) -> bool,
) -> Result<bool, Error> {
    let mut query = db.prepare_cached(CANDIDATES)?;
    for prefix in std::iter::once(key).chain(literal_target_prefixes(key)) {
        let mut rows = query.query([prefix])?;
        while let Some(row) = rows.next()? {
            let alias = row.get_ref(0)?.as_str().map_err(|_| Error::InvalidData)?;
            if alias != prefix && (prefix != key || !alias.starts_with(key)) {
                break;
            }
            if !literal_collision(key, alias) || !Catalog::unlisted(alias) {
                continue;
            }
            let owner = row.get_ref(1)?.as_str().map_err(|_| Error::InvalidData)?;
            if !Catalog::ambiguous_target(owner) && matches(owner) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

impl Store {
    pub(crate) async fn recent_alias_targets(
        &self,
        recent: HashSet<String>,
    ) -> Result<HashSet<String>, Error> {
        if recent.is_empty() {
            return Ok(HashSet::new());
        }
        self.db
            .read(move |db| {
                let tx = db.unchecked_transaction()?;
                let mut targets = HashSet::new();
                for key in recent {
                    matching_alias(&tx, &key, |owner| {
                        targets.insert(owner.to_owned());
                        false
                    })?;
                }
                tx.commit()?;
                Ok(targets)
            })
            .await
    }

    pub(crate) async fn conflicts_with_alias(
        &self,
        name: &str,
        recent: HashSet<String>,
    ) -> Result<bool, Error> {
        let key = literal_key(name);
        let unlisted = Catalog::unlisted(&key);
        if !unlisted && recent.is_empty() {
            return Ok(false);
        }
        self.db
            .read(move |db| {
                let tx = db.unchecked_transaction()?;
                if unlisted && matching_alias(&tx, &key, |owner| owner != key)? {
                    return Ok(true);
                }
                for previous in recent {
                    if matching_alias(&tx, &previous, |owner| literal_collision(&key, owner))? {
                        return Ok(true);
                    }
                }
                tx.commit()?;
                Ok(false)
            })
            .await
    }
}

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
        !Catalog::ambiguous_target(&self.name.key)
    }

    pub(super) fn put(&self, tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
        if registered_alias(tx, &self.name.key)? {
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

pub(super) fn validate(db: &Connection) -> Result<(), Error> {
    let mut stmt = db.prepare_cached(include_str!("queries/check_synonyms.sql"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let text = |index: usize| row.get_ref(index)?.as_str().map_err(|_| Error::InvalidData);
        let alias = text(0)?;
        if alias != text(2)? || literal_key(alias) != text(3)? || literal_key(text(1)?) != text(4)?
        {
            return Err(Error::InvalidData);
        }
    }
    Ok(())
}
