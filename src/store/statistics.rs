use std::collections::BTreeMap;

use base64ct::{Base64UrlUnpadded, Encoding as _};
use serde::{Deserialize, Serialize};
use sqlitedb::rusqlite::{Connection, OptionalExtension, Transaction, params};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::fingerprint::escaped_hash;
use crate::category::Category;
use crate::game::reports::CategoryTotals;
use crate::game::round::Round;
use crate::scope::Scope;
use crate::turn::Turn;

use super::{Error, snapshot};

const LOG: &str = include_str!("queries/record_log.sql");
const SESSION: &str = include_str!("queries/record_session.sql");
const RECEIPT: &str = include_str!("queries/record_receipt.sql");
const ANALYTICS: &str = include_str!("queries/record_analytics.sql");
const STORED_RECEIPT: &str = include_str!("queries/completion_hash.sql");
const STORED_ANALYTICS: &str = include_str!("queries/analytics_hash.sql");
const NICKNAME: &str = include_str!("queries/save_nickname.sql");
const STATS: &str = include_str!("queries/complete_stats.sql");
const BEST: &str = include_str!("queries/save_best.sql");
const READ: &str = include_str!("queries/read_stats.sql");
const WRONG_COUNTS: &str = include_str!("queries/wrong_counts.sql");

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CategoryStats {
    pub games_completed: u32,
    pub surrenders: u32,
    pub questions_asked: u32,
    pub hints_used: u32,
    pub best_question_count: Option<u32>,
    pub best_target: Option<String>,
}

pub struct UserStats {
    pub games: u32,
    pub categories: BTreeMap<String, CategoryStats>,
}

pub(super) fn read(db: &Connection, room: &str, user: &str) -> Result<Option<UserStats>, Error> {
    let row = db
        .query_row(READ, params![room, user], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .optional()?;
    let Some((games, raw)) = row else {
        return Ok(None);
    };
    let games = u32::try_from(games).map_err(|_| Error::InvalidData)?;
    let categories = decode_categories(raw.as_deref())?;
    Ok(Some(UserStats { games, categories }))
}

fn decode_categories(raw: Option<&str>) -> Result<BTreeMap<String, CategoryStats>, Error> {
    raw.map(jsonv::from_str)
        .transpose()
        .map(Option::unwrap_or_default)
        .map_err(|_| Error::InvalidData)
}

pub(super) fn group_categories(
    stats: BTreeMap<String, CategoryStats>,
) -> Result<BTreeMap<String, CategoryTotals>, Error> {
    let mut grouped = BTreeMap::<String, CategoryTotals>::new();
    for category in Category::ALL {
        grouped.insert(category.key().into(), CategoryTotals::default());
    }
    for (key, raw) in stats {
        let name = match key.parse::<Category>() {
            Ok(category) => category.key().to_owned(),
            Err(_) => key.trim().to_ascii_lowercase(),
        };
        if name.is_empty() {
            continue;
        }
        let entry = grouped.entry(name).or_default();
        let add = |a: u32, b: u32| a.checked_add(b).ok_or(Error::InvalidData);
        entry.games_completed = add(entry.games_completed, raw.games_completed)?;
        entry.surrenders = add(entry.surrenders, raw.surrenders)?;
        entry.questions_asked = add(entry.questions_asked, raw.questions_asked)?;
        entry.hints_used = add(entry.hints_used, raw.hints_used)?;
    }
    Ok(grouped)
}

pub(super) fn validate(db: &Connection) -> Result<(), Error> {
    let mut query = db.prepare(include_str!("queries/validate_statistics.sql"))?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        u32::try_from(row.get::<_, i64>(0)?).map_err(|_| Error::InvalidData)?;
        let raw: Option<String> = row.get(1)?;
        let categories = decode_categories(raw.as_deref())?;
        group_categories(categories)?;
    }
    Ok(())
}

pub(super) fn player_id(room: &str, user: &str) -> String {
    format!("player:v3:{}:{room}:{user}", room.len())
}

fn hash(data: &impl Serialize) -> Result<String, Error> {
    Ok(escaped_hash(
        &serde_json::to_string(data).map_err(|_| Error::InvalidData)?,
    ))
}

fn session_id(scope: &str, category: &str, message: &str) -> Result<String, Error> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Identity<'a> {
        chat_id: &'a str,
        category: &'a str,
        message_id: &'a str,
    }
    let fingerprint = hash(&Identity {
        chat_id: scope.trim(),
        category: &category.trim().to_ascii_uppercase(),
        message_id: message.trim(),
    })?;
    Ok(format!("completion:msg:{fingerprint}"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Completion<'a> {
    session_id: &'a str,
    chat_id: &'a str,
    category: &'a str,
    target: &'a str,
    result: &'a str,
    participant_count: u32,
    question_count: u32,
    hint_count: u32,
    completed_at: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Player<'a> {
    session_id: &'a str,
    chat_id: &'a str,
    user_id: &'a str,
    sender: &'a str,
    category: &'a str,
    question_count: u32,
    hint_count: u32,
    wrong_guess_count: u32,
    result: &'a str,
    target: &'a str,
    completed_at: &'a str,
}

impl Player<'_> {
    fn receipt(&self, total: u32) -> Result<String, Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Receipt<'a> {
            session_id: &'a str,
            chat_id: &'a str,
            user_id: &'a str,
            category: &'a str,
            result: &'a str,
            question_count: u32,
            hint_count: u32,
            wrong_guess_count: u32,
            target: &'a str,
            total_game_question_count: u32,
            completed_at: &'a str,
        }
        hash(&Receipt {
            session_id: self.session_id,
            chat_id: self.chat_id,
            user_id: self.user_id,
            category: self.category,
            result: self.result,
            question_count: self.question_count,
            hint_count: self.hint_count,
            wrong_guess_count: self.wrong_guess_count,
            target: self.target,
            total_game_question_count: total,
            completed_at: self.completed_at,
        })
    }

    fn claim(&self, tx: &Transaction<'_>, game: &Game<'_>) -> Result<bool, Error> {
        let expected = self.receipt(game.total)?;
        let inserted = tx.execute(
            RECEIPT,
            params![self.session_id, self.user_id, expected, game.now],
        )?;
        if inserted == 1 {
            return Ok(true);
        }
        let stored: String = tx.query_one(
            STORED_RECEIPT,
            params![self.session_id, self.user_id],
            |r| r.get(0),
        )?;
        if expected != stored {
            return Err(Error::CompletionConflict);
        }
        Ok(false)
    }

    fn record(&self, tx: &Transaction<'_>, game: &Game<'_>) -> Result<(), Error> {
        if self.claim(tx, game)? {
            self.update(tx, game)?;
        }
        if !self.sender.is_empty() {
            tx.execute(
                NICKNAME,
                params![game.room, self.user_id, self.sender, game.now, self.chat_id],
            )?;
        }
        tx.execute(
            LOG,
            params![
                self.session_id,
                game.room,
                self.user_id,
                self.sender,
                game.category.key(),
                self.question_count,
                self.hint_count,
                self.wrong_guess_count,
                self.result,
                (!self.target.is_empty()).then_some(self.target),
                game.now
            ],
        )?;
        Ok(())
    }

    fn update(&self, tx: &Transaction<'_>, game: &Game<'_>) -> Result<(), Error> {
        let path = format!("$.{}", self.category);
        let room = game.room;
        let user = self.user_id;
        let mut categories = match read(tx, room, user)? {
            Some(row) if row.games == u32::MAX => return Err(Error::InvalidData),
            Some(row) => row.categories,
            None => BTreeMap::new(),
        };
        let stats = categories.entry(self.category.to_owned()).or_default();
        let won = !self.target.is_empty();
        let surrendered = u32::from(self.result == "SURRENDER");
        increment(&mut stats.games_completed, 1)?;
        increment(&mut stats.surrenders, surrendered)?;
        increment(&mut stats.questions_asked, self.question_count)?;
        increment(&mut stats.hints_used, self.hint_count)?;
        if won
            && stats
                .best_question_count
                .is_none_or(|score| game.total < score)
        {
            stats.best_question_count = Some(game.total);
            stats.best_target = Some(self.target.to_owned());
        }
        let json = serde_json::to_string(stats).map_err(|_| Error::InvalidData)?;
        group_categories(categories)?;
        tx.execute(
            STATS,
            params![
                player_id(room, user),
                room,
                user,
                surrendered,
                self.question_count,
                self.hint_count,
                self.wrong_guess_count,
                json,
                game.now,
                path
            ],
        )?;
        if won {
            self.save_best(tx, game)?;
        }
        Ok(())
    }

    fn save_best(&self, tx: &Transaction<'_>, game: &Game<'_>) -> Result<(), Error> {
        tx.execute(
            BEST,
            params![
                game.room,
                self.user_id,
                game.total,
                self.wrong_guess_count,
                self.target,
                game.category.key(),
                game.now
            ],
        )?;
        Ok(())
    }
}

fn increment(value: &mut u32, delta: u32) -> Result<(), Error> {
    *value = value.checked_add(delta).ok_or(Error::InvalidData)?;
    Ok(())
}

struct Game<'a> {
    room: &'a str,
    category: Category,
    total: u32,
    now: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Logs<'a> {
    session_id: &'a str,
    logs: Vec<Player<'a>>,
}

impl Completion<'_> {
    fn record(
        &self,
        tx: &Transaction<'_>,
        game: &Game<'_>,
        logs: &Logs<'_>,
    ) -> Result<bool, Error> {
        let expected = (hash(self)?, hash(logs)?);
        let inserted = tx.execute(
            ANALYTICS,
            params![self.session_id, expected.0, expected.1, game.now],
        )?;
        if inserted == 0 {
            let stored: (String, String) =
                tx.query_one(STORED_ANALYTICS, [self.session_id], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
            if expected != stored {
                return Err(Error::CompletionConflict);
            }
        }
        let created = tx.execute(
            SESSION,
            params![
                self.session_id,
                game.room,
                game.category.key(),
                self.target,
                self.result,
                self.participant_count,
                self.question_count,
                self.hint_count,
                game.now
            ],
        )?;
        Ok(inserted == 1 && created == 1)
    }
}

struct Counts<'a> {
    asked: BTreeMap<&'a str, u32>,
    wrong: BTreeMap<String, u32>,
}

impl<'a> Counts<'a> {
    fn load(tx: &Transaction<'_>, round: &'a Round, scope: &str, now: i64) -> Result<Self, Error> {
        let wrong = tx
            .prepare_cached(WRONG_COUNTS)?
            .query_map(params![scope, now], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut asked = BTreeMap::new();
        for user in round.questions.iter().filter_map(|q| q.user.as_deref()) {
            increment(asked.entry(user.trim()).or_default(), 1)?;
        }
        Ok(Self { asked, wrong })
    }

    fn logs<'b>(
        &self,
        session: &Completion<'b>,
        players: &'b BTreeMap<String, String>,
        actor: &str,
    ) -> Logs<'b> {
        let logs: Vec<Player<'b>> = players
            .iter()
            .map(|(user, sender)| Player {
                session_id: session.session_id,
                chat_id: session.chat_id,
                user_id: user,
                sender: sender.trim(),
                category: session.category,
                question_count: self.asked.get(user.as_str()).copied().unwrap_or(0),
                hint_count: session.hint_count,
                wrong_guess_count: self.wrong.get(user).copied().unwrap_or(0),
                result: session.result,
                target: if user == actor { session.target } else { "" },
                completed_at: session.completed_at,
            })
            .collect();
        Logs {
            session_id: session.session_id,
            logs,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Finish<'a> {
    pub turn: &'a Turn,
    pub round: &'a Round,
    pub correct: bool,
    pub capture: bool,
    pub now: i64,
}

fn old_scope_id(scope: &Scope) -> String {
    let Some(thread) = scope.thread() else {
        return scope.room().to_owned();
    };
    format!(
        "roomthread:v1:{}:{}",
        Base64UrlUnpadded::encode_string(scope.room().as_bytes()),
        Base64UrlUnpadded::encode_string(thread.as_bytes())
    )
}

fn historical_scope(
    tx: &Transaction<'_>,
    turn: &Turn,
    category: &str,
    started: i64,
) -> Result<Option<String>, Error> {
    if (turn.scope.thread().is_none() && !turn.scope.room().starts_with("roomthread:"))
        || !tx.query_one(
            include_str!("queries/legacy_receipts.sql"),
            [started],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Ok(None);
    }
    let old = old_scope_id(&turn.scope);
    let key = session_id(&old, category, &turn.message_id)?;
    let prior = tx.query_one(
        include_str!("queries/legacy_completion.sql"),
        [key],
        |row| row.get::<_, bool>(0),
    )?;
    Ok(prior.then_some(old))
}

fn verify_historical(
    tx: &Transaction<'_>,
    game: &Game<'_>,
    session: &Completion<'_>,
    logs: &Logs<'_>,
) -> Result<(), Error> {
    let recorded = tx
        .query_row(STORED_ANALYTICS, [session.session_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .optional()?;
    if recorded != Some((hash(session)?, hash(logs)?)) {
        return Err(Error::CompletionConflict);
    }
    for player in &logs.logs {
        let received = tx
            .query_row(
                STORED_RECEIPT,
                params![session.session_id, player.user_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        if received != Some(player.receipt(game.total)?) {
            return Err(Error::CompletionConflict);
        }
    }
    Ok(())
}

pub(super) fn complete(tx: &Transaction<'_>, finish: Finish<'_>) -> Result<(), Error> {
    let Finish {
        turn,
        round,
        correct,
        capture,
        now,
    } = finish;
    let scope = turn.scope.id();
    let game = Game {
        room: turn.scope.room(),
        category: round.topic.category,
        total: u32::try_from(round.questions.len()).map_err(|_| Error::InvalidData)?,
        now,
    };
    let category = game.category.key().to_ascii_uppercase();
    let historical = historical_scope(tx, turn, &category, round.created_at)?;
    let receipt_scope = historical.as_deref().unwrap_or(&scope);
    let session_id = session_id(receipt_scope, &category, &turn.message_id)?;
    let completed = OffsetDateTime::from_unix_timestamp_nanos(i128::from(now) * 1_000_000)
        .map_err(|_| Error::Time)?
        .format(&Rfc3339)
        .map_err(|_| Error::Time)?;
    let players = snapshot::players(tx, &scope, now)?;
    let session = Completion {
        session_id: &session_id,
        chat_id: receipt_scope,
        category: &category,
        target: if correct { round.topic.name.trim() } else { "" },
        result: if correct { "CORRECT" } else { "SURRENDER" },
        participant_count: u32::try_from(players.len().max(1)).map_err(|_| Error::InvalidData)?,
        question_count: game.total,
        hint_count: u32::try_from(round.hints.len()).map_err(|_| Error::InvalidData)?,
        completed_at: &completed,
    };
    let counts = Counts::load(tx, round, &scope, now)?;
    let logs = counts.logs(&session, &players, &turn.user_id);
    if historical.is_some() {
        return verify_historical(tx, &game, &session, &logs);
    }
    for player in &logs.logs {
        player.record(tx, &game)?;
    }
    if session.record(tx, &game, &logs)? && capture {
        super::replay::save(tx, &session_id, finish, &players)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_id_matches_a_persisted_receipt_with_special_characters() {
        let actual = session_id("room<1>", "FOOD&DRINK", "msg\u{2028}x").unwrap();
        assert_eq!(
            actual,
            "completion:msg:58c60c3d916446b01fa18c87d48fa9b64cb1c5917bb7849cad045576f219d6b6"
        );
    }
}
