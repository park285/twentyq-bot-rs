use sqlitedb::rusqlite::{Connection, OptionalExtension, params};
use time::{Duration, OffsetDateTime, UtcOffset};

use super::{Error, Store, statistics};
use crate::command::Period;
use crate::game::reports::{PlayerActivity, PlayerReport, RoomReport};
use crate::scope::Scope;
use crate::turn::Turn;

const NICKNAME: &str = include_str!("queries/read_nickname.sql");
const PLAYER: &str = include_str!("queries/read_player_nickname.sql");
const TOTALS: &str = include_str!("queries/room_totals.sql");
const ACTIVITY: &str = include_str!("queries/room_activity.sql");

fn since(period: Period, now: i64) -> Result<i64, Error> {
    let kst = UtcOffset::from_hms(9, 0, 0).map_err(|_| Error::Time)?;
    let today = OffsetDateTime::from_unix_timestamp_nanos(i128::from(now) * 1_000_000)
        .map_err(|_| Error::Time)?
        .checked_to_offset(kst)
        .ok_or(Error::Time)?
        .date();
    let day = match period {
        Period::All => return super::cleanup::year_ago(now),
        Period::Daily => today,
        Period::Weekly => today
            .checked_sub(Duration::days(i64::from(
                today.weekday().number_days_from_monday(),
            )))
            .ok_or(Error::Time)?,
        Period::Monthly => today.replace_day(1).map_err(|_| Error::Time)?,
    };
    let start = day.midnight().assume_offset(kst);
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
        .optional()
        .map_err(Error::stored)?
    {
        return Ok(Some(player));
    }
    db.query_row(NICKNAME, params![scope.room(), name], read)
        .optional()
        .map_err(Error::stored)
}

enum Subject {
    Current(Player),
    Nickname(String),
}

impl Subject {
    fn report(self, db: &Connection, scope: &Scope, now: i64) -> Result<PlayerReport, Error> {
        let by_name = matches!(self, Self::Nickname(_));
        let player = match self {
            Self::Current(player) => player,
            Self::Nickname(name) => {
                let Some(found) = nickname(db, scope, &name, now)? else {
                    return Ok(PlayerReport::Unknown(name));
                };
                found
            }
        };
        match statistics::read(db, scope.room(), &player.id)? {
            Some(stats) => Ok(PlayerReport::Recorded {
                nickname: player.name,
                games: stats.games,
                categories: statistics::group_categories(stats.categories)?,
            }),
            None if by_name => Ok(PlayerReport::NoGames(player.name)),
            None => Ok(PlayerReport::Missing),
        }
    }
}

impl Store {
    pub(crate) async fn user_stats(
        &self,
        turn: &Turn,
        target: Option<&str>,
    ) -> Result<PlayerReport, Error> {
        let scope = turn.scope.clone();
        let subject = match target {
            Some(name) => Subject::Nickname(name.to_owned()),
            None => Subject::Current(Player {
                id: turn.user_id.clone(),
                name: turn
                    .sender
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_default(),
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

    pub(crate) async fn room_stats(&self, room: &str, period: Period) -> Result<RoomReport, Error> {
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

fn room_report(db: &Connection, room: &str, period: Period, now: i64) -> Result<RoomReport, Error> {
    let start = since(period, now)?;
    let (games, correct) = db.query_row(TOTALS, params![room, start, now], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?;
    let mut report = RoomReport {
        period,
        games,
        correct,
        participants: 0,
        players: Vec::new(),
    };
    if games == 0 {
        return Ok(report);
    }
    let mut query = db.prepare_cached(ACTIVITY)?;
    read_activity(query.query(params![room, start, now])?, &mut report)?;
    Ok(report)
}

fn read_activity(
    mut rows: sqlitedb::rusqlite::Rows<'_>,
    report: &mut RoomReport,
) -> Result<(), Error> {
    let mut next = rows.next()?;
    while let Some(first) = next {
        let user: String = first.get(0).map_err(Error::stored)?;
        let sender = first.get(1).map_err(Error::stored)?;
        let mut games = 1_u32;
        loop {
            next = rows.next()?;
            let Some(row) = next else { break };
            let id = row.get_ref(0)?.as_str().map_err(|_| Error::InvalidData)?;
            if id != user {
                break;
            }
            games = games.checked_add(1).ok_or(Error::InvalidData)?;
        }
        report.participants = report
            .participants
            .checked_add(1)
            .ok_or(Error::InvalidData)?;
        report.rank(PlayerActivity { sender, games });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::format_description::well_known::Rfc3339;

    fn millis(value: &str) -> i64 {
        let parsed = OffsetDateTime::parse(value, &Rfc3339).unwrap();
        i64::try_from(parsed.unix_timestamp_nanos() / 1_000_000).unwrap()
    }

    #[test]
    fn weekly_and_monthly_periods_start_at_local_midnight() {
        for (instant, monday, first) in [
            ("2024-03-31T23:59:59.999+09:00", "2024-03-25", "2024-03-01"),
            ("2024-03-31T15:00:00Z", "2024-04-01", "2024-04-01"),
            ("2025-01-01T00:00:00+09:00", "2024-12-30", "2025-01-01"),
            ("2024-02-29T12:00:00+09:00", "2024-02-26", "2024-02-01"),
        ] {
            let now = millis(instant);
            let midnight = |day| millis(&format!("{day}T00:00:00+09:00"));
            assert_eq!(since(Period::Weekly, now).unwrap(), midnight(monday));
            assert_eq!(since(Period::Monthly, now).unwrap(), midnight(first));
        }
    }
}
