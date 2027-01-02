use std::sync::PoisonError;
use std::sync::atomic::Ordering;
use std::time::Duration;

use workercontract::{QueueValues, SampleTime};

use super::activity::{Counts, Queue};
use super::{connection::Store, error::Error};

pub(super) struct Total {
    worker: String,
    state: String,
    count: u64,
    oldest: i64,
}

impl Store {
    pub(crate) fn record_contention(&self, error: &Error) -> bool {
        if !error.is_contention() {
            return false;
        }
        self.activity.contention.fetch_add(1, Ordering::Relaxed);
        true
    }

    async fn totals(&self, now: i64) -> Result<Vec<Total>, Error> {
        self.db
            .read(move |db| {
                let mut query = db.prepare_cached(include_str!("queries/backlog.sql"))?;
                let rows = query.query_map([now], |row| {
                    Ok(Total {
                        worker: row.get(0)?,
                        state: row.get(1)?,
                        count: row.get::<_, i64>(2)?.unsigned_abs(),
                        oldest: row.get(3)?,
                    })
                })?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .await
    }

    pub(crate) async fn sample(&self, budget: Duration) {
        let at = SampleTime::now();
        let data = tokio::time::timeout(budget, async {
            let now = self.now()?;
            self.totals(now).await.map(|items| (now, items))
        })
        .await;
        let _guard = self
            .activity
            .sample
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        for queue in self.activity.queues() {
            let Ok(Ok((now, items))) = &data else {
                queue.meter.update(None, at);
                continue;
            };
            queue.meter.update(Some(queue.measure(items, *now)), at);
        }
    }
}

impl Queue {
    fn measure(&self, items: &[Total], now: i64) -> (QueueValues, Counts) {
        let mut values = QueueValues::default();
        let mut counts = Vec::with_capacity(self.states.len());
        for &state in self.states {
            let entry = items
                .iter()
                .find(|item| item.worker == self.id && item.state == state);
            counts.push((state, entry.map_or(0, |v| v.count)));
        }
        if let Some(row) = items
            .iter()
            .find(|item| item.worker == self.id && item.state == "ready")
        {
            values.depth = row.count;
            values.oldest_queued_age =
                Duration::from_millis(now.saturating_sub(row.oldest).max(0).unsigned_abs());
        }
        (values, counts)
    }
}
