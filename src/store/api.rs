use sqlitedb::Priority;
use sqlitedb::rusqlite::{Connection, OptionalExtension, Params, Row, Transaction, params};

pub use super::synonyms::Registration;
use super::{Error, Store, commit};
use crate::scope::token;

pub mod rows;

macro_rules! sql {
    ($name:literal) => {
        include_str!(concat!("queries/api/", $name, ".sql"))
    };
}

mod synonyms;

#[derive(Clone, Copy, Debug)]
pub struct Page {
    pub limit: i64,
    pub offset: i64,
}

impl Page {
    const fn args(self) -> [i64; 2] {
        [self.limit, self.offset]
    }
}

pub enum Read {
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

pub enum View {
    Personal(rows::Personal),
    Summary(rows::Summary),
    Sessions(Page, Vec<rows::Session>),
    Session(rows::Session),
    Games(Page, Vec<rows::Game>),
    Game(rows::Game),
    Leaderboard(Page, Vec<rows::Standing>),
    Categories(Vec<rows::Category>),
    Nicknames(Page, Vec<rows::Nickname>),
    Users(Page, Vec<rows::User>, i64),
    User(rows::User),
    Synonyms(Page, Vec<rows::Synonym>),
    Audits(Page, Vec<rows::Audit>),
    Refunds(Page, Vec<rows::Refund>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Updated {
    Cleared,
    Deleted(usize),
    Saved,
}

pub enum Write {
    Clear(String),
    Expired,
    Reset(String),
    Upsert(Registration),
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

fn list<T>(
    db: &Connection,
    sql: &str,
    args: impl Params,
    mapper: impl FnMut(&Row<'_>) -> sqlitedb::rusqlite::Result<T>,
) -> Result<Vec<T>, Error> {
    Ok(db
        .prepare_cached(sql)?
        .query_map(args, mapper)?
        .collect::<Result<_, _>>()?)
}

impl Read {
    fn fetch(self, db: &Connection, now: i64) -> Result<Option<View>, Error> {
        let view = match self {
            Self::Personal { room, user } => db
                .query_row(sql!("personal"), [room, user], rows::personal)
                .optional()?
                .map(View::Personal),
            Self::Session(id) => db
                .query_row(sql!("session"), params![now, id], rows::session)
                .optional()?
                .map(View::Session),
            Self::Game(id) => db
                .query_row(sql!("game"), [id], rows::game)
                .optional()?
                .map(View::Game),
            Self::User(id) => db
                .query_row(sql!("user"), [id], rows::user)
                .optional()?
                .map(View::User),
            Self::Summary => Some(View::Summary(db.query_one(
                sql!("stats"),
                [now, super::cleanup::year_ago(now)?],
                rows::summary,
            )?)),
            Self::Sessions(page) => Some(View::Sessions(
                page,
                list(
                    db,
                    sql!("sessions"),
                    [now, page.limit, page.offset],
                    rows::session,
                )?,
            )),
            Self::Games { page, room } => {
                let games = match room {
                    Some(room) => list(
                        db,
                        sql!("room_games"),
                        params![room, page.limit, page.offset],
                        rows::game,
                    )?,
                    None => list(db, sql!("games"), page.args(), rows::game)?,
                };
                Some(View::Games(page, games))
            }
            Self::Leaderboard(page) => Some(View::Leaderboard(
                page,
                list(db, sql!("leaderboard"), page.args(), rows::standing)?,
            )),
            Self::Categories => Some(View::Categories(list(
                db,
                sql!("categories"),
                [],
                rows::category,
            )?)),
            Self::Nicknames(page) => Some(View::Nicknames(
                page,
                list(db, sql!("nicknames"), page.args(), rows::nickname)?,
            )),
            Self::Users(page) => {
                let users = list(db, sql!("users"), page.args(), rows::user)?;
                let total = db.query_one(sql!("user_count"), [], |r| r.get(0))?;
                Some(View::Users(page, users, total))
            }
            Self::Synonyms { query, page } => {
                Some(View::Synonyms(page, page.synonyms(db, &query)?))
            }
            Self::Audits(page) => Some(View::Audits(
                page,
                list(db, sql!("audits"), page.args(), rows::audit)?,
            )),
            Self::Refunds(page) => Some(View::Refunds(
                page,
                list(db, sql!("refunds"), page.args(), rows::refund)?,
            )),
        };
        Ok(view)
    }
}

fn clear(tx: &Transaction<'_>, key: &str, now: i64) -> Result<(), Error> {
    let busy: bool = tx.query_one(sql!("occupied"), params![token(key), now], |row| row.get(0))?;
    if busy {
        return Err(Error::Fenced);
    }
    commit::clear(tx, key)
}

impl Write {
    fn execute(self, tx: &Transaction<'_>, now: i64) -> Result<Updated, Error> {
        let result = match self {
            Self::Clear(key) => {
                clear(tx, &key, now)?;
                Updated::Cleared
            }
            Self::Expired => Updated::Deleted(tx.execute(
                include_str!("queries/expire/game_runtime_sessions.sql"),
                [now, 500],
            )?),
            Self::Reset(id) => Updated::Deleted(tx.execute(sql!("reset_user"), [id])?),
            Self::Delete(alias) => Updated::Deleted(tx.execute(sql!("remove_synonym"), [alias])?),
            Self::Upsert(batch) => {
                batch.put(tx, now)?;
                Updated::Saved
            }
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
                Updated::Saved
            }
            Self::Refund {
                game,
                user,
                reason,
                admin,
            } => {
                tx.execute(sql!("refund"), params![game, user, admin, reason, now])?;
                Updated::Saved
            }
        };
        Ok(result)
    }
}

impl Store {
    pub(crate) async fn view(&self, query: Read) -> Result<Option<View>, Error> {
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

    pub(crate) async fn update(&self, action: Write) -> Result<Updated, Error> {
        if matches!(&action, Write::Upsert(_)) {
            self.index_synonyms().await?;
        }
        self.write(Priority::Normal, move |tx, clock| {
            action.execute(tx, clock.now()?)
        })
        .await
    }
}
