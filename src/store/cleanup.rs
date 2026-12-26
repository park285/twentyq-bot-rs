use std::collections::VecDeque;
use std::time::Duration;

use super::{Error, Store};
use sqlitedb::rusqlite::fallible_iterator::FallibleIterator;
use sqlitedb::rusqlite::{Batch, Transaction, params};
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
    include_str!("queries/expire/game_pending_messages.sql"),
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

pub(super) fn expire_game_scopes(tx: &Transaction<'_>, cutoff: i64) -> Result<(), Error> {
    let limit = i64::try_from(BATCH).map_err(|_| Error::InvalidData)?;
    let mut statements = Batch::new(tx, include_str!("queries/expire_legacy_scopes.sql"));
    while let Some(mut remove) = statements.next()? {
        while remove.execute([cutoff, limit])? == BATCH {}
    }
    Ok(())
}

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
mod tests {
    use super::*;
    use crate::store::tests::setup;
    use std::sync::atomic::Ordering;
    use time::format_description::well_known::Rfc3339;

    const NOW: i64 = 1_800_000_000_000;

    #[tokio::test]
    async fn bounded_cleanup_yields_to_all_tables_and_preserves_unsent_work() {
        let (_temp, store) = setup().await;
        store.clock.millis.store(NOW, Ordering::Relaxed);
        seed_backlog(&store).await;
        let first = store.cleanup().await.unwrap();
        assert_eq!(
            first,
            Cleanup {
                deleted: 8000,
                backlogged: 1
            }
        );
        assert_survivors(&store).await;
        assert_eq!(
            store.cleanup().await.unwrap(),
            Cleanup {
                deleted: 20,
                backlogged: 0
            }
        );
        assert_eq!(store.cleanup().await.unwrap(), Cleanup::default());
    }

    async fn seed_backlog(store: &Store) {
        store.write(Priority::Normal,|tx,_|{
            tx.execute_batch("
                WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<8017)
                INSERT INTO iris_nonce(scope,nonce_key,expires_at,created_at) SELECT 'twentyq','nonce-'||n,1,1 FROM seq;
                INSERT INTO game_pending_messages(game,chat_id,user_id,payload,enqueued_at,expires_at,claim_status,claim_attempts,claim_token,lease_until,continuation_token)
                VALUES ('twentyq','room','a','{}',0,10,'claimed',1,'x',20,NULL),
                ('twentyq','room','b','{}',0,10,'claimed',1,'y',10,'y'),
                ('twentyq','room','c','{}',0,10,'queued',0,NULL,NULL,NULL);
                WITH states(s) AS (VALUES ('manual_review'), ('accepted'), ('outcome_unknown'), ('retryable_pre_dispatch'))
                INSERT INTO iris_reply_outbox(scope,message_id,phase,ordinal,room_id,client_request_id,payload,payload_hash,status,available_at,created_at,updated_at,expires_at,terminal_reason)
                SELECT 'twentyq',s,'reply',0,'room','request-'||s,'{}',format('%064x',1),s,0,0,0,1,iif(s='manual_review','review',NULL) FROM states;
            ")?;
            Ok(())
        }).await.unwrap();
    }

    async fn assert_survivors(store: &Store) {
        store
            .db
            .read(|db| -> Result<_, Error> {
                assert_eq!(
                    db.query_one("SELECT user_id FROM game_pending_messages", [], |r| r
                        .get::<_, String>(0))?,
                    "a"
                );
                assert_eq!(
                    db.query_one(
                        "SELECT COUNT(*) FROM iris_reply_outbox WHERE status <> 'accepted'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )?,
                    3
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn terminal_inbox_retention_is_longer_than_iris_admission() {
        let (_temp, store) = setup().await;
        store.clock.millis.store(NOW, Ordering::Relaxed);
        store
            .write(Priority::Normal, |tx, _| seed_terminals(tx))
            .await
            .unwrap();
        assert_eq!(store.cleanup().await.unwrap().deleted, 0);
        store.clock.millis.fetch_add(1, Ordering::Relaxed);
        assert_eq!(store.cleanup().await.unwrap().deleted, 2);
    }

    fn seed_terminals(tx: &Transaction<'_>) -> Result<(), Error> {
        for (i, status, days, reason) in [
            (1, "completed", 8, None),
            (2, "manual_review", 30, Some("callback_timeout_uncertain")),
        ] {
            tx.execute("INSERT INTO iris_webhook_inbox(scope,message_id,ordering_key,payload,status,available_at,created_at,updated_at,terminal_at,terminal_reason) VALUES ('twentyq',format('sha256:%064x',?1),format('sha256:%064x',?1),'{}',?2,0,0,0,?3,?4)",params![i,status,NOW-days*86_400_000_i64+1,reason])?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn leap_day_is_normalized_and_retention_excludes_the_exact_cutoff() {
        let millis = |raw| {
            i64::try_from(
                OffsetDateTime::parse(raw, &Rfc3339)
                    .unwrap()
                    .unix_timestamp_nanos()
                    / 1_000_000,
            )
            .unwrap()
        };
        let now = millis("2028-02-29T01:30:11.017+09:00");
        let cutoff = millis("2027-03-01T01:30:11.017+09:00");
        assert_eq!(year_ago(now).unwrap(), cutoff);
        let (_temp, store) = setup().await;
        store.clock.millis.store(now, Ordering::Relaxed);
        store.write(Priority::Normal,move|tx,_|{
            tx.execute("INSERT INTO game_completion_stats_events VALUES ('a','user',format('%064x',0),?1-1),('b','user',format('%064x',0),?1)",[cutoff])?;
            Ok(())
        }).await.unwrap();
        assert_eq!(
            store.retain_statistics().await.unwrap(),
            Cleanup {
                deleted: 1,
                backlogged: 0
            }
        );
        assert_eq!(store.retain_statistics().await.unwrap(), Cleanup::default());
    }

    #[tokio::test]
    async fn backlog_does_not_leave_participants_in_an_empty_summary() {
        let (_dir, store) = setup().await;
        store.clock.millis.store(NOW, Ordering::Relaxed);
        store.write(Priority::Normal,|tx,_|{
            tx.execute_batch("
                WITH RECURSIVE series(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM series WHERE n<10001)
                INSERT INTO game_sessions(session_id,chat_id,category,target,result,participant_count,question_count,hint_count,completed_at,created_at)
                SELECT 'game'||n,'r','FOOD','사과','CORRECT',2,1,0,1,1 FROM series;
                INSERT INTO game_logs(session_id,chat_id,user_id,sender,category,question_count,hint_count,wrong_guess_count,result,target,completed_at,created_at)
                SELECT session_id,chat_id,user,user,category,1,0,0,result,target,1,1 FROM game_sessions
                CROSS JOIN (SELECT 'a' user UNION ALL SELECT 'b');
            ")?;
            Ok(())
        }).await.unwrap();
        let initial = store.retain_statistics().await.unwrap();
        assert_eq!(initial.backlogged, 1);
        let summary = store
            .view(crate::store::api::Read::Summary)
            .await
            .unwrap()
            .unwrap();
        let crate::store::api::View::Summary(summary) = summary else {
            panic!()
        };
        assert_eq!(summary.games_played, 0);
        assert_eq!(summary.participants, 0);
        assert_eq!(
            store.retain_statistics().await.unwrap(),
            Cleanup {
                deleted: 2,
                backlogged: 0
            }
        );
    }
}
