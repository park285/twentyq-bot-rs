use std::collections::VecDeque;
use std::time::Duration;

use super::{Error, Store};
use sqlitedb::rusqlite::{Transaction, params};
use sqlitedb::{Priority, WriteOptions};
use time::{OffsetDateTime, UtcOffset};
use tokio::time::Instant;

const BATCH: usize = 500;
const MAX_PER_TICK: usize = 8_000;
const MAX_PER_TABLE: usize = 40;
const RUNTIME: &[&str] = &[
    include_str!("queries/expire/iris_nonce.sql"),
    include_str!("queries/expire/scope_leases.sql"),
    include_str!("queries/expire/inbox_completed.sql"),
    include_str!("queries/expire/inbox_review.sql"),
    include_str!("queries/expire/iris_reply_outbox.sql"),
    include_str!("queries/expire/game_runtime_sessions.sql"),
    include_str!("queries/expire/game_runtime_categories.sql"),
    include_str!("queries/expire/game_runtime_hint_counts.sql"),
    include_str!("queries/expire/game_runtime_history.sql"),
    include_str!("queries/expire/game_replay_transcripts.sql"),
    include_str!("queries/expire/game_replay_failures.sql"),
    include_str!("queries/expire/game_runtime_players.sql"),
    include_str!("queries/expire/game_runtime_wrong_guesses.sql"),
    include_str!("queries/expire/game_runtime_surrender_votes.sql"),
    include_str!("queries/expire/game_runtime_judge_consensus.sql"),
    include_str!("queries/expire/game_runtime_topic_history.sql"),
    include_str!("queries/expire/game_rate_limits.sql"),
];
const STATISTICS: &[&str] = &[
    include_str!("queries/expire/game_sessions.sql"),
    include_str!("queries/expire/game_logs.sql"),
    include_str!("queries/expire/game_completion_stats_events.sql"),
    include_str!("queries/expire/game_completion_analytics_events.sql"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cleanup {
    pub deleted: usize,
    pub backlogged: usize,
}

#[derive(Clone, Copy)]
struct Window {
    cutoff: i64,
    end: Option<Instant>,
}

impl Store {
    async fn remove_batch(
        &self,
        sql: &'static str,
        window: Window,
        limit: usize,
    ) -> Result<usize, Error> {
        let limit = i64::try_from(limit).map_err(|_| Error::InvalidData)?;
        self.write_with(
            WriteOptions {
                priority: Priority::Normal,
                deadline: window.end,
            },
            move |tx, _| {
                Ok(tx
                    .prepare_cached(sql)?
                    .execute(params![window.cutoff, limit])?)
            },
        )
        .await
    }

    pub async fn cleanup(&self) -> Result<Cleanup, Error> {
        let cutoff = self.now()?;
        let end = Instant::now() + Duration::from_secs(30);
        let window = Window {
            cutoff,
            end: Some(end),
        };
        let mut work = VecDeque::from(RUNTIME.to_vec());
        let mut deleted = 0;
        while Instant::now() < end && deleted < MAX_PER_TICK && !work.is_empty() {
            let remaining = MAX_PER_TICK - deleted;
            let pending = std::mem::take(&mut work);
            let outcome = self
                .write_with(
                    WriteOptions {
                        priority: Priority::Normal,
                        deadline: window.end,
                    },
                    move |tx, _| purge_round(tx, pending, window.cutoff, remaining),
                )
                .await;
            match outcome {
                Ok((tx_deleted, next_work)) => {
                    deleted += tx_deleted;
                    work = next_work;
                }
                Err(Error::Expired) => {
                    work = VecDeque::from(RUNTIME.to_vec());
                    break;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(Cleanup {
            deleted,
            backlogged: work.len(),
        })
    }

    pub async fn retain_statistics(&self) -> Result<Cleanup, Error> {
        let cutoff = year_ago(self.now()?)?;
        let window = Window { cutoff, end: None };
        let mut report = Cleanup::default();
        for &sql in STATISTICS {
            let count = self.retain_table(sql, window).await?;
            report.deleted += count;
            report.backlogged += usize::from(count == BATCH * MAX_PER_TABLE);
        }
        self.write(Priority::Normal, |tx, _| {
            tx.execute(include_str!("queries/retire_legacy_receipts.sql"), [])?;
            Ok(())
        })
        .await?;
        Ok(report)
    }

    async fn retain_table(&self, sql: &'static str, window: Window) -> Result<usize, Error> {
        let mut total = 0;
        for _ in 0..MAX_PER_TABLE {
            let count = self.remove_batch(sql, window, BATCH).await?;
            total += count;
            if count < BATCH {
                break;
            }
        }
        Ok(total)
    }
}

fn purge_round(
    tx: &Transaction<'_>,
    mut queue: VecDeque<&'static str>,
    cutoff: i64,
    remaining: usize,
) -> Result<(usize, VecDeque<&'static str>), Error> {
    let mut tx_deleted = 0_usize;
    let mut checked = 0_usize;
    let round = queue.len();
    while checked < round && tx_deleted < BATCH && tx_deleted < remaining {
        let Some(sql) = queue.pop_front() else {
            break;
        };
        checked += 1;
        let limit = BATCH.min(remaining - tx_deleted);
        let limit_i64 = i64::try_from(limit).map_err(|_| Error::InvalidData)?;
        let count = tx
            .prepare_cached(sql)?
            .execute(params![cutoff, limit_i64])?;
        tx_deleted += count;
        if count == limit {
            queue.push_back(sql);
        }
    }
    Ok((tx_deleted, queue))
}

pub(super) fn year_ago(millis: i64) -> Result<i64, Error> {
    let zone = UtcOffset::from_hms(9, 0, 0).map_err(|_| Error::Time)?;
    let now = OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000)
        .map_err(|_| Error::Time)?
        .to_offset(zone);
    let year = now.year() - 1;
    let past = now
        .replace_year(year)
        .or_else(|_| {
            now.replace_day(28)?
                .replace_year(year)
                .map(|d| d + time::Duration::DAY)
        })
        .map_err(|_| Error::Time)?;
    i64::try_from(past.unix_timestamp_nanos() / 1_000_000).map_err(|_| Error::Time)
}

#[cfg(test)]
mod tests;
