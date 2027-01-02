use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashSet};

use serde::{Deserialize, Serialize};
use sqlitedb::rusqlite::{Connection, OptionalExtension, params};

use super::{connection::Store, error::Error};
use crate::category::Category;
use crate::command::TopicRequest;
use crate::game::Topic;
use crate::game::round::{Ballot, Hint, MAX_WRONG_SHOWN, QuestionRecord, Round, WrongGuesses};

const LOAD_ALIASES: &str = include_str!("queries/load_aliases.sql");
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
    #[serde(rename = "replayTraceV1", skip_serializing_if = "Option::is_none")]
    pub trace: Option<crate::decisions::PropertyTrace>,
    #[serde(
        rename = "hintMetaV1",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub hint_meta: Option<crate::game::round::HintMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

pub(super) fn ballot(db: &Connection, id: &str, now: i64) -> Result<Option<Ballot>, Error> {
    let raw: Option<String> = db
        .query_row(LOAD_BALLOT, params![id, now], |row| row.get(0))
        .optional()
        .map_err(Error::stored)?;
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
        let raw: String = row.get(0).map_err(Error::stored)?;
        let item: HistoryItem = jsonv::from_str(&raw).map_err(|_| Error::InvalidData)?;
        match item.question_number {
            1.. => questions.push(QuestionRecord {
                question: item.question,
                answer: item.answer.parse().map_err(|_| Error::InvalidData)?,
                chain: item.is_chain,
                trace: item.trace,
                user: item.user_id,
            }),
            -1 => {
                if item.hint_meta.as_ref().is_some_and(|meta| !meta.valid()) {
                    return Err(Error::InvalidData);
                }
                hints.push(Hint {
                    text: item.answer,
                    after: questions.len(),
                    meta: item.hint_meta,
                });
            }
            _ => return Err(Error::InvalidData),
        }
    }
    let count: i64 = db
        .query_row(LOAD_HINT_COUNT, params![id, now], |row| row.get(0))
        .optional()?
        .unwrap_or(0);
    if i64::try_from(hints.len()).map_err(|_| Error::InvalidData)? != count {
        return Err(Error::InvalidData);
    }
    Ok(History { questions, hints })
}

pub(super) fn players(
    db: &Connection,
    id: &str,
    now: i64,
) -> Result<BTreeMap<String, String>, Error> {
    db.prepare_cached(LOAD_PLAYERS)?
        .query_map(params![id, now], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()
        .map_err(Error::stored)
}

fn attach_aliases(db: &Connection, topic: &mut Topic) -> Result<(), Error> {
    let target_key = crate::game::literal_key(&topic.name);
    let mut query = db.prepare_cached(LOAD_ALIASES)?;
    let mut seen = crate::topics::aliases(topic)
        .map(crate::game::literal_key)
        .collect::<HashSet<_>>();
    let mut rows = query.query([&target_key])?;
    while let Some(row) = rows.next()? {
        let alias = row.get_ref(0)?.as_str().map_err(|_| Error::InvalidData)?;
        let key = row.get_ref(1)?.as_str().map_err(|_| Error::InvalidData)?;
        if crate::topics::Catalog::accepts_alias(topic.category, &target_key, key)
            && seen.insert(key.to_owned())
            && let Some(list) = topic
                .details
                .entry("aliases")
                .or_insert_with(|| serde_json::Value::Array(Vec::new()))
                .as_array_mut()
        {
            list.push(serde_json::Value::from(alias));
        }
    }
    Ok(())
}

fn wrong_guesses(db: &Connection, id: &str, now: i64) -> Result<WrongGuesses, Error> {
    let mut query = db.prepare_cached(LOAD_WRONG)?;
    let mut rows = query.query(params![id, now])?;
    let mut latest = BinaryHeap::new();
    let mut total = 0_usize;
    while let Some(row) = rows.next()? {
        let guess = row.get_ref(0)?.as_str().map_err(|_| Error::InvalidData)?;
        let at: i64 = row.get(1)?;
        total = total.checked_add(1).ok_or(Error::InvalidData)?;
        if latest.len() < MAX_WRONG_SHOWN {
            latest.push(Reverse((at, guess.to_owned())));
        } else if let Some(mut oldest) = latest.peek_mut() {
            let Reverse((when, word)) = &mut *oldest;
            if (at, guess) > (*when, word.as_str()) {
                *when = at;
                guess.clone_into(word);
            }
        }
    }
    let recent = latest
        .into_sorted_vec()
        .into_iter()
        .rev()
        .map(|Reverse((_, guess))| guess)
        .collect();
    Ok(WrongGuesses { recent, total })
}

pub(super) fn state(
    db: &Connection,
    id: &str,
    user: &str,
    now: i64,
) -> Result<Option<Round>, Error> {
    let row = db
        .query_row(LOAD_ROUND, params![id, now], |r| {
            Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()
        .map_err(Error::stored)?;
    let Some((raw, created_at, expires_at)) = row else {
        return Ok(None);
    };
    let secret: Secret = jsonv::from_str(&raw).map_err(|_| Error::InvalidData)?;
    let topic = secret.topic()?;
    let History { questions, hints } = history(db, id, now)?;
    let wrong = wrong_guesses(db, id, now)?;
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

pub(super) fn load(
    db: &Connection,
    id: &str,
    user: &str,
    now: i64,
) -> Result<Option<Round>, Error> {
    let Some(mut round) = state(db, id, user, now)? else {
        return Ok(None);
    };
    attach_aliases(db, &mut round.topic)?;
    Ok(Some(round))
}

type RoundLoader = fn(&Connection, &str, &str, i64) -> Result<Option<Round>, Error>;

impl Store {
    pub(crate) async fn round(&self, id: String, user: String) -> Result<Option<Round>, Error> {
        self.read_round(id, user, load).await
    }

    pub(crate) async fn round_state(
        &self,
        id: String,
        user: String,
    ) -> Result<Option<Round>, Error> {
        self.read_round(id, user, state).await
    }

    async fn read_round(
        &self,
        id: String,
        user: String,
        fetch: RoundLoader,
    ) -> Result<Option<Round>, Error> {
        let clock = self.clock.clone();
        self.db
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let snapshot = fetch(&tx, &id, &user, clock.now()?)?;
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
            recent.push(row.map_err(Error::stored)?);
        }
        Ok(())
    };
    collect("global", "")?;
    for category in Category::ALL.into_iter().filter(|c| request.allows(*c)) {
        collect("category", category.key())?;
    }
    Ok(recent)
}
