use std::collections::BTreeMap;

use sqlitedb::rusqlite::{Connection, OptionalExtension, params};
use time::{Date, Duration, Month, OffsetDateTime, UtcOffset};

use super::statistics::{self, CategoryStats, UserStats};
use super::{Error, Store};
use crate::category::Category;
use crate::command::Period;
use crate::messages::{fixed, render};
use crate::scope::Scope;
use crate::turn::Turn;

const NICKNAME: &str = include_str!("queries/read_nickname.sql");
const PLAYER: &str = include_str!("queries/read_player_nickname.sql");
const TOTALS: &str = include_str!("queries/room_totals.sql");
const ACTIVITY: &str = include_str!("queries/room_activity.sql");

fn since(period: Period, now: i64) -> Result<i64, Error> {
    let utc = OffsetDateTime::from_unix_timestamp_nanos(i128::from(now) * 1_000_000)
        .map_err(|_| Error::Time)?;
    let start = match period {
        Period::All => return super::cleanup::year_ago(now),
        Period::Daily => {
            let kst = UtcOffset::from_hms(9, 0, 0).map_err(|_| Error::Time)?;
            utc.to_offset(kst).date().midnight().assume_offset(kst)
        }
        Period::Weekly => utc.checked_sub(Duration::days(7)).ok_or(Error::Time)?,
        Period::Monthly => {
            let year = utc.year() - i32::from(utc.month() == Month::January);
            let first = Date::from_calendar_date(year, utc.month().previous(), 1)
                .map_err(|_| Error::Time)?;
            utc.replace_date(first)
                .checked_add(Duration::days(i64::from(utc.day()) - 1))
                .ok_or(Error::Time)?
        }
    };
    i64::try_from(start.unix_timestamp_nanos().div_euclid(1_000_000)).map_err(|_| Error::Time)
}

struct Player {
    id: String,
    name: String,
}

fn nickname(db: &Connection, scope: &Scope, name: &str, now: i64) -> Result<Option<Player>, Error> {
    let read = |r: &sqlitedb::rusqlite::Row<'_>| {
        Ok(Player {
            id: r.get(0)?,
            name: r.get(1)?,
        })
    };
    if let Some(player) = db
        .query_row(PLAYER, params![scope.id(), name, now], read)
        .optional()?
    {
        return Ok(Some(player));
    }
    Ok(db
        .query_row(NICKNAME, params![scope.room(), name], read)
        .optional()?)
}

pub(super) fn group_categories(
    stats: BTreeMap<String, CategoryStats>,
) -> Result<BTreeMap<String, CategoryStats>, Error> {
    let mut grouped = BTreeMap::<String, CategoryStats>::new();
    for category in Category::ALL {
        grouped.insert(category.key().into(), CategoryStats::default());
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

fn format_user(stats: UserStats, nickname: &str) -> Result<String, Error> {
    let grouped = group_categories(stats.categories)?;
    let sum = grouped
        .values()
        .map(|s| u64::from(s.games_completed))
        .sum::<u64>();
    let games = if sum > 0 { sum } else { u64::from(stats.games) };
    let mut lines = vec![render(
        "stats.header",
        &[("nickname", nickname), ("totalGames", &games.to_string())],
    )];
    let mut entries: Vec<_> = grouped.into_iter().collect();
    entries.sort_by_key(|(name, entry)| {
        let category = name.parse::<Category>().ok();
        (
            std::cmp::Reverse(entry.games_completed),
            category.is_none(),
            category,
        )
    });
    for (name, entry) in entries {
        append_category(&mut lines, &name, &entry);
    }
    Ok(lines.join("\n"))
}

fn append_category(lines: &mut Vec<String>, name: &str, entry: &CategoryStats) {
    let label = match name.parse::<Category>() {
        Ok(category) => category.label(),
        Err(_) => name,
    };
    let games = entry.games_completed;
    let correct = games.saturating_sub(entry.surrenders);
    let rate = u64::from(correct) * 100 / u64::from(games.max(1));
    let average = |n| {
        if games == 0 {
            "0.0".to_owned()
        } else {
            format!("{:.1}", f64::from(n) / f64::from(games))
        }
    };
    lines.push(render(
        "stats.category.header",
        &[("category", label), ("games", &games.to_string())],
    ));
    lines.push(render(
        "stats.category.results",
        &[
            ("surrender", &entry.surrenders.to_string()),
            ("completionRate", &rate.to_string()),
        ],
    ));
    lines.push(render(
        "stats.category.averages",
        &[
            ("avgQuestions", &average(entry.questions_asked)),
            ("avgHints", &average(entry.hints_used)),
        ],
    ));
}

enum Subject {
    Current(Player),
    Nickname(String),
}

impl Subject {
    fn report(self, db: &Connection, scope: &Scope, now: i64) -> Result<String, Error> {
        let by_name = matches!(self, Self::Nickname(_));
        let player = match self {
            Self::Current(player) => player,
            Self::Nickname(name) => {
                let Some(found) = nickname(db, scope, &name, now)? else {
                    return Ok(render("stats.user_not_found", &[("nickname", &name)]));
                };
                found
            }
        };
        match statistics::read(db, scope.room(), &player.id)? {
            Some(stats) => format_user(stats, &player.name),
            None if by_name => Ok(render("stats.no_stats", &[("nickname", &player.name)])),
            None => Ok(fixed("stats.not_found")),
        }
    }
}

impl Store {
    pub(crate) async fn user_stats(
        &self,
        turn: &Turn,
        target: Option<&str>,
    ) -> Result<String, Error> {
        let scope = turn.scope.clone();
        let subject = match target {
            Some(name) => Subject::Nickname(name.to_owned()),
            None => Subject::Current(Player {
                id: turn.user_id.clone(),
                name: turn
                    .sender
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| fixed("user.anonymous")),
            }),
        };
        let clock = self.clock.clone();
        self.db
            .read(move |db| {
                let tx = db.unchecked_transaction()?;
                let result = subject.report(&tx, &scope, clock.now()?)?;
                tx.commit()?;
                Ok(result)
            })
            .await
    }

    pub(crate) async fn room_stats(&self, room: &str, period: Period) -> Result<String, Error> {
        let room = room.to_owned();
        let clock = self.clock.clone();
        self.db
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let value = room_report(&tx, &room, period, clock.now()?)?;
                tx.commit()?;
                Ok(value)
            })
            .await
    }
}

fn room_report(db: &Connection, room: &str, period: Period, now: i64) -> Result<String, Error> {
    let start = since(period, now)?;
    let end = if period == Period::All { i64::MAX } else { now };
    let label = fixed(match period {
        Period::All => "stats.period.all",
        Period::Daily => "stats.period.daily",
        Period::Weekly => "stats.period.weekly",
        Period::Monthly => "stats.period.monthly",
    });
    let (games, correct): (u32, u32) = db.query_row(TOTALS, params![room, start, end], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?;
    if games == 0 {
        return Ok(render("stats.room.no_games", &[("period", &label)]));
    }
    let Activity {
        participants,
        lines: activity,
    } = active_players(db, room, start, end)?;
    let rate = u64::from(correct) * 100 / u64::from(games);
    let mut sections = vec![
        render("stats.room.header", &[("period", &label)]),
        render(
            "stats.room.summary",
            &[
                ("totalGames", &games.to_string()),
                ("totalParticipants", &participants.to_string()),
                ("completionRate", &rate.to_string()),
            ],
        ),
    ];
    if !activity.is_empty() {
        sections.push(format!(
            "{}\n{}",
            fixed("stats.room.activity_header"),
            activity.join("\n")
        ));
    }
    Ok(sections.join("\n\n"))
}

struct Activity {
    participants: u32,
    lines: Vec<String>,
}

fn active_players(db: &Connection, room: &str, start: i64, now: i64) -> Result<Activity, Error> {
    let mut participants = 0;
    let mut activity = Vec::new();
    {
        let mut query = db.prepare_cached(ACTIVITY)?;
        let mut rows = query.query(params![room, start, now])?;
        while let Some(row) = rows.next()? {
            participants = row.get::<_, u32>(2)?;
            activity.push(render(
                "stats.room.activity_item",
                &[
                    ("sender", &row.get::<_, String>(0)?),
                    ("games", &row.get::<_, u32>(1)?.to_string()),
                ],
            ));
        }
    }

    Ok(Activity {
        participants,
        lines: activity,
    })
}
