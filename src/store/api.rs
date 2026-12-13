use serde_json::{Value, json};
use sqlitedb::Priority;
use sqlitedb::rusqlite::{Connection, OptionalExtension, Params, Row, Transaction, params};

use super::{Error, Store, commit};
use crate::scope::token;
use crate::turn::Reply;

mod rows;

macro_rules! sql {
    ($name:literal) => {
        include_str!(concat!("queries/api/", $name, ".sql"))
    };
}

#[derive(Clone, Copy, Debug)]
pub struct Page {
    pub limit: i64,
    pub offset: i64,
}

impl Page {
    fn wrap(self, key: &str, items: Vec<Value>) -> Value {
        let mut page = json!({"status":"ok","limit":self.limit,"offset":self.offset});
        page[key] = Value::Array(items);
        page
    }

    const fn args(self) -> [i64; 2] {
        [self.limit, self.offset]
    }
}

pub enum Read {
    Status(String),
    Personal { room: String, user: String },
    Summary,
    Sessions(Page),
    Session(String),
    Games { page: Page, room: Option<String> },
    Game(String),
    Leaderboard(Page),
    Categories,
    Nicknames(Page),
    Users(Page),
    User(String),
    Synonyms { query: String, page: Page },
    Audits(Page),
    Refunds(Page),
}

pub enum Write {
    Clear(String),
    Expired,
    Reset(String),
    Upsert {
        canonical: String,
        aliases: Vec<String>,
    },
    Delete(String),
    Audit {
        game: String,
        question: i32,
        verdict: String,
        reason: String,
        admin: String,
    },
    Refund {
        game: String,
        user: String,
        reason: String,
        admin: String,
    },
}

fn list(
    db: &Connection,
    sql: &str,
    args: impl Params,
    mapper: impl FnMut(&Row<'_>) -> sqlitedb::rusqlite::Result<Value>,
) -> Result<Vec<Value>, Error> {
    Ok(db
        .prepare_cached(sql)?
        .query_map(args, mapper)?
        .collect::<Result<_, _>>()?)
}

fn status(db: &Connection, key: &str, now: i64) -> Result<Option<Value>, Error> {
    let Some(round) = super::snapshot::load(db, key, "", now)? else {
        return Ok(None);
    };
    let text = round
        .status(None)
        .into_iter()
        .filter_map(|reply| match reply {
            Reply::Text(line) => Some(line),
            Reply::Notice(_) | Reply::Waiting(_) | Reply::Help { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(Some(json!({"status":text})))
}

impl Page {
    fn sessions(self, db: &Connection, now: i64) -> Result<Value, Error> {
        let sessions = list(
            db,
            sql!("sessions"),
            [now, self.limit, self.offset],
            rows::session,
        )?;
        Ok(self.wrap("sessions", sessions))
    }

    fn games(self, db: &Connection, room: Option<&str>) -> Result<Value, Error> {
        let games = match room {
            Some(room) => list(
                db,
                sql!("room_games"),
                params![room, self.limit, self.offset],
                rows::game,
            )?,
            None => list(db, sql!("games"), self.args(), rows::game)?,
        };
        Ok(self.wrap("games", games))
    }

    fn leaderboard(self, db: &Connection) -> Result<Value, Error> {
        let mut rank = self.offset;
        let entries = list(db, sql!("leaderboard"), self.args(), |row| {
            rank = rank.saturating_add(1);
            rows::leaderboard(row, rank)
        })?;
        Ok(self.wrap("leaderboard", entries))
    }

    fn synonyms(self, db: &Connection, query: &str) -> Result<Value, Error> {
        let query_key = crate::game::literal_key(query);
        let query_folded = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc()
            .normalize(query)
            .to_lowercase();
        let all = list(db, sql!("synonyms"), [], rows::synonym)?;
        let matches = |value: &Value| {
            if query.is_empty() {
                return true;
            }
            let check = |field: &str| {
                let text = value[field].as_str().unwrap_or_default();
                text.contains(query)
                    || (!query_folded.is_empty()
                        && icu_normalizer::ComposingNormalizerBorrowed::new_nfkc()
                            .normalize(text)
                            .to_lowercase()
                            .contains(&query_folded))
                    || (!query_key.is_empty()
                        && crate::game::literal_key(text).contains(&query_key))
            };
            check("alias") || check("canonical")
        };
        let skip = usize::try_from(self.offset).unwrap_or(0);
        let take = usize::try_from(self.limit).unwrap_or(0);
        let items = all
            .into_iter()
            .filter(matches)
            .skip(skip)
            .take(take)
            .collect();
        Ok(self.wrap("synonyms", items))
    }
}

impl Read {
    fn fetch(self, db: &Connection, now: i64) -> Result<Option<Value>, Error> {
        let result = match self {
            Self::Status(key) => status(db, &key, now)?,
            Self::Personal { room, user } => db
                .query_row(sql!("personal"), [room, user], rows::personal)
                .optional()?,
            Self::Session(scope) => db
                .query_row(sql!("session"), params![now, scope], rows::session)
                .optional()?,
            Self::Game(id) => db.query_row(sql!("game"), [id], rows::game).optional()?,
            Self::User(id) => db.query_row(sql!("user"), [id], rows::user).optional()?,
            Self::Summary => Some(db.query_one(
                sql!("stats"),
                [now, super::cleanup::year_ago(now)?],
                rows::summary,
            )?),
            Self::Sessions(page) => Some(page.sessions(db, now)?),
            Self::Games { page, room } => Some(page.games(db, room.as_deref())?),
            Self::Leaderboard(page) => Some(page.leaderboard(db)?),
            Self::Categories => Some(
                json!({"status":"ok","categories":list(db,sql!("categories"),[],rows::category)?}),
            ),
            Self::Nicknames(page) => Some(page.wrap(
                "nicknames",
                list(db, sql!("nicknames"), page.args(), rows::nickname)?,
            )),
            Self::Users(page) => {
                let mut users =
                    page.wrap("users", list(db, sql!("users"), page.args(), rows::user)?);
                users["total"] = db
                    .query_one(sql!("user_count"), [], |r| r.get::<_, i64>(0))?
                    .into();
                Some(users)
            }
            Self::Synonyms { query, page } => Some(page.synonyms(db, &query)?),
            Self::Audits(page) => Some(page.wrap(
                "audits",
                list(db, sql!("audits"), page.args(), rows::audit)?,
            )),
            Self::Refunds(page) => Some(page.wrap(
                "refunds",
                list(db, sql!("refunds"), page.args(), rows::refund)?,
            )),
        };
        Ok(result)
    }
}

fn clear(tx: &Transaction<'_>, key: &str, now: i64) -> Result<(), Error> {
    let busy: bool = tx.query_one(sql!("occupied"), params![token(key), now], |row| row.get(0))?;
    if busy {
        return Err(Error::Fenced);
    }
    commit::clear(tx, key)
}

fn put_synonyms(
    tx: &Transaction<'_>,
    canonical: &str,
    aliases: &[String],
    now: i64,
) -> Result<(), Error> {
    let existing: Vec<(String, String)> = tx
        .prepare_cached(sql!("all_synonyms"))?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let canonical = canonical.trim();
    let canonical_key = crate::game::literal_key(canonical);
    if existing
        .iter()
        .any(|(alias, _)| crate::game::literal_key(alias) == canonical_key)
    {
        return Err(Error::InvalidData);
    }
    let stored_canonical = existing
        .iter()
        .find(|(_, name)| crate::game::literal_key(name) == canonical_key)
        .map_or(canonical, |(_, name)| name.as_str());
    let mut stmt = tx.prepare_cached(sql!("put_synonym"))?;
    for alias in aliases {
        let alias = alias.trim();
        let alias_key = crate::game::literal_key(alias);
        let conflicts = existing.iter().any(|(stored_alias, stored_canonical)| {
            crate::game::literal_key(stored_canonical) == alias_key
                || (crate::game::literal_key(stored_alias) == alias_key && stored_alias != alias)
        });
        if conflicts {
            return Err(Error::InvalidData);
        }
        stmt.execute(params![alias, stored_canonical, now])?;
    }
    Ok(())
}

fn remove_synonym(tx: &Transaction<'_>, alias: &str) -> Result<usize, Error> {
    Ok(tx.execute(sql!("remove_synonym"), [alias])?)
}

impl Write {
    fn execute(self, tx: &Transaction<'_>, now: i64) -> Result<Value, Error> {
        let mut result = json!({"status":"ok"});
        match self {
            Self::Clear(key) => {
                clear(tx, &key, now)?;
                result["deleted"] = true.into();
            }
            Self::Expired => {
                result["deleted"] = tx
                    .execute(
                        include_str!("queries/expire/game_runtime_sessions.sql"),
                        [now, 500],
                    )?
                    .into();
            }
            Self::Reset(id) => result["deleted"] = tx.execute(sql!("reset_user"), [id])?.into(),
            Self::Delete(alias) => {
                result["deleted"] = remove_synonym(tx, &alias)?.into();
            }
            Self::Upsert { canonical, aliases } => put_synonyms(tx, &canonical, &aliases, now)?,
            Self::Audit {
                game,
                question,
                verdict,
                reason,
                admin,
            } => {
                tx.execute(
                    sql!("audit"),
                    params![game, question, verdict, reason, admin, now],
                )?;
            }
            Self::Refund {
                game,
                user,
                reason,
                admin,
            } => {
                tx.execute(sql!("refund"), params![game, user, admin, reason, now])?;
            }
        }
        Ok(result)
    }
}

impl Store {
    pub(crate) async fn view(&self, query: Read) -> Result<Option<Value>, Error> {
        let clock = self.clock.clone();
        self.db
            .read(move |db| {
                let tx = db.unchecked_transaction()?;
                let view = query.fetch(&tx, clock.now()?)?;
                tx.commit()?;
                Ok(view)
            })
            .await
    }

    pub(crate) async fn update(&self, action: Write) -> Result<Value, Error> {
        self.write(Priority::Normal, move |tx, clock| {
            action.execute(tx, clock.now()?)
        })
        .await
    }
}
