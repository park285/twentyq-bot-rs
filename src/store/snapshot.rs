use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlitedb::rusqlite::{Connection, OptionalExtension, params};

use super::{Error, Store};
use crate::category::Category;
use crate::command::TopicRequest;
use crate::game::Topic;
use crate::game::round::{Ballot, Hint, QuestionRecord, Round};

const LOAD_ROUND: &str = include_str!("queries/load_round.sql");
const LOAD_HISTORY: &str = include_str!("queries/load_history.sql");
const LOAD_HINT_COUNT: &str = include_str!("queries/load_hint_count.sql");
const LOAD_PLAYERS: &str = include_str!("queries/load_players.sql");
const LOAD_WRONG: &str = include_str!("queries/load_wrong.sql");
const LOAD_BALLOT: &str = include_str!("queries/load_ballot.sql");
const LOAD_COOLDOWN: &str = include_str!("queries/load_cooldown.sql");
const LOAD_RECENT: &str = include_str!("queries/load_recent.sql");

#[derive(Deserialize, Serialize)]
pub(super) struct Secret {
    pub target: String,
    pub category: Category,
    pub intro: String,
    #[serde(default)]
    pub description: String,
}

impl Secret {
    fn topic(self) -> Result<Topic, Error> {
        if self.target.trim().is_empty() {
            return Err(Error::InvalidData);
        }
        let details = if self.description.is_empty() {
            serde_json::Map::new()
        } else {
            jsonv::from_str(&self.description).map_err(|_| Error::InvalidData)?
        };
        Ok(Topic {
            name: self.target,
            category: self.category,
            details,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HistoryItem {
    pub question_number: i64,
    pub question: String,
    pub answer: String,
    pub is_chain: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

pub(super) fn ballot(db: &Connection, id: &str, now: i64) -> Result<Option<Ballot>, Error> {
    let raw: Option<String> = db
        .query_row(LOAD_BALLOT, params![id, now], |row| row.get(0))
        .optional()?;
    raw.map(|data| {
        let vote: Ballot = jsonv::from_str(&data).map_err(|_| Error::InvalidData)?;
        if !vote.valid_stored() {
            return Err(Error::InvalidData);
        }
        Ok(vote)
    })
    .transpose()
}

struct History {
    questions: Vec<QuestionRecord>,
    hints: Vec<Hint>,
}

fn history(db: &Connection, id: &str, now: i64) -> Result<History, Error> {
    let mut stmt = db.prepare_cached(LOAD_HISTORY)?;
    let mut rows = stmt.query(params![id, now])?;
    let mut questions = Vec::new();
    let mut hints = Vec::new();
    while let Some(row) = rows.next()? {
        let raw: String = row.get(0)?;
        let item: HistoryItem = jsonv::from_str(&raw).map_err(|_| Error::InvalidData)?;
        match item.question_number {
            1.. => questions.push(QuestionRecord {
                question: item.question,
                answer: item.answer.parse().map_err(|_| Error::InvalidData)?,
                chain: item.is_chain,
                user: item.user_id,
            }),
            -1 => hints.push(Hint {
                text: item.answer,
                after: questions.len(),
            }),
            _ => return Err(Error::InvalidData),
        }
    }
    let count: u32 = db
        .query_row(LOAD_HINT_COUNT, params![id, now], |row| row.get(0))
        .optional()?
        .unwrap_or(0);
    if u32::try_from(hints.len()).map_err(|_| Error::InvalidData)? != count {
        return Err(Error::InvalidData);
    }
    Ok(History { questions, hints })
}

pub(super) fn players(
    db: &Connection,
    id: &str,
    now: i64,
) -> Result<BTreeMap<String, String>, Error> {
    Ok(db
        .prepare_cached(LOAD_PLAYERS)?
        .query_map(params![id, now], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?)
}

fn attach_aliases(db: &Connection, topic: &mut Topic) -> Result<(), Error> {
    let target_key = crate::game::literal_key(&topic.name);
    let mut query = db.prepare_cached(include_str!("queries/load_aliases.sql"))?;
    let rows = query.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (alias, canonical) = row?;
        if crate::game::literal_key(&canonical) != target_key {
            continue;
        }
        let alias_key = crate::game::literal_key(&alias);
        let value = serde_json::Value::String(alias);
        let Some(list) = topic
            .details
            .entry("aliases")
            .or_insert_with(|| serde_json::Value::Array(Vec::new()))
            .as_array_mut()
        else {
            continue;
        };
        if !list
            .iter()
            .filter_map(serde_json::Value::as_str)
            .any(|existing| crate::game::literal_key(existing) == alias_key)
        {
            list.push(value);
        }
    }
    Ok(())
}

pub(super) fn load(
    db: &Connection,
    id: &str,
    user: &str,
    now: i64,
) -> Result<Option<Round>, Error> {
    let row = db
        .query_row(LOAD_ROUND, params![id, now], |r| {
            Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    let Some((raw, created_at, expires_at)) = row else {
        return Ok(None);
    };
    let secret: Secret = jsonv::from_str(&raw).map_err(|_| Error::InvalidData)?;
    let mut topic = secret.topic()?;
    attach_aliases(db, &mut topic)?;
    let History { questions, hints } = history(db, id, now)?;
    let wrong = db
        .prepare_cached(LOAD_WRONG)?
        .query_map(params![id, now], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let wait_ms: i64 = db
        .query_row(LOAD_COOLDOWN, params![id, user, now], |r| r.get(0))
        .optional()?
        .unwrap_or(0);
    Ok(Some(Round {
        topic,
        created_at,
        expires_at,
        questions,
        hints,
        wrong,
        players: players(db, id, now)?,
        ballot: ballot(db, id, now)?,
        guess_wait: u64::try_from(wait_ms)
            .map_err(|_| Error::InvalidData)?
            .div_ceil(1000),
    }))
}

impl Store {
    pub(crate) async fn round(&self, id: String, user: String) -> Result<Option<Round>, Error> {
        let clock = self.clock.clone();
        self.db
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let snapshot = load(&tx, &id, &user, clock.now()?)?;
                tx.commit()?;
                Ok(snapshot)
            })
            .await
    }

    pub(crate) async fn recent(
        &self,
        id: String,
        request: TopicRequest,
    ) -> Result<Vec<String>, Error> {
        let clock = self.clock.clone();
        self.db
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let now = clock.now()?;
                let recent = read_recent(&tx, &id, request, now)?;
                tx.commit()?;
                Ok(recent)
            })
            .await
    }
}

fn read_recent(
    db: &Connection,
    id: &str,
    request: TopicRequest,
    now: i64,
) -> Result<Vec<String>, Error> {
    let mut recent = Vec::new();
    let mut query = db.prepare_cached(LOAD_RECENT)?;
    let mut collect = |scope: &str, key: &str| -> Result<(), Error> {
        let rows = query.query_map(params![id, scope, key, now], |row| row.get::<_, String>(0))?;
        for row in rows {
            recent.push(row?);
        }
        Ok(())
    };
    collect("global", "")?;
    for category in Category::ALL.into_iter().filter(|c| request.allows(*c)) {
        collect("category", category.key())?;
    }
    Ok(recent)
}
