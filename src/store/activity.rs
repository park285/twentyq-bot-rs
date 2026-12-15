use std::fmt::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use workercontract::{
    Counters, ExecutorTracker, QueueScope, QueueSnapshot, QueueSnapshotErrorCode, QueueTarget,
    QueueValues, Registration, SampleTime, Totals,
};

use super::{Error, Store};

type Counts = Vec<(&'static str, u64)>;

struct Latest {
    snapshot: QueueSnapshot,
    counts: Counts,
}

impl Default for Latest {
    fn default() -> Self {
        Self {
            snapshot: QueueSnapshot::unavailable(QueueSnapshotErrorCode::NotSampled, None),
            counts: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct Meter {
    pub tracker: ExecutorTracker,
    pub totals: Arc<Counters>,
    latest: Mutex<Latest>,
}

impl Meter {
    pub fn registration(self: &Arc<Self>, id: &str) -> Registration {
        let running = Arc::clone(self);
        let backlog = Arc::clone(self);
        Registration {
            worker_id: id.to_owned(),
            queue_target: QueueTarget::Sqlite(QueueScope::Shared),
            per_job_deadline_validated: true,
            executor: Some(Box::new(move || {
                Some(running.tracker.snapshot(Instant::now()))
            })),
            queue: Some(Box::new(move || {
                backlog
                    .latest
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .snapshot
            })),
            totals: Totals::Counters(Arc::clone(&self.totals)),
        }
    }

    fn update(&self, result: Option<(QueueValues, Counts)>, at: SampleTime) {
        let mut latest = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((values, counts)) = result {
            latest.snapshot = QueueSnapshot::current(values, at);
            latest.counts = counts;
        } else {
            latest.counts.clear();
            latest.snapshot = QueueSnapshot::unavailable(
                QueueSnapshotErrorCode::Failed,
                latest.snapshot.last_success_at_epoch_ms(),
            );
        }
    }

    fn render(&self, worker: &str, text: &mut String) -> fmt::Result {
        let latest = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
        writeln!(
            text,
            "twentyq_backlog_snapshot_success{{queue=\"{worker}\"}} {}",
            u8::from(latest.snapshot.depth().is_some())
        )?;
        if let Some(time) = latest.snapshot.last_success_at_epoch_ms() {
            writeln!(
                text,
                "twentyq_backlog_snapshot_last_success_timestamp_seconds{{queue=\"{worker}\"}} {}",
                time / 1000
            )?;
        }
        for &(status, count) in &latest.counts {
            writeln!(text, "twentyq_{worker}_rows{{status=\"{status}\"}} {count}")?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Activity {
    sample: RwLock<()>,
    pub contention: AtomicU64,
    pub reply_ready: tokio::sync::Notify,
    pub inbox: Arc<Meter>,
    pub pending: Arc<Meter>,
    pub outbox: Arc<Meter>,
}

struct Queue {
    id: &'static str,
    meter: Arc<Meter>,
    states: &'static [&'static str],
}

impl Activity {
    pub(crate) fn with_sample<T>(&self, read: impl FnOnce() -> T) -> T {
        let _guard = self.sample.read().unwrap_or_else(PoisonError::into_inner);
        read()
    }

    fn queues(&self) -> [Queue; 3] {
        [
            Queue {
                id: "webhook_inbox",
                meter: Arc::clone(&self.inbox),
                states: &["pending", "processing", "completed", "manual_review"],
            },
            Queue {
                id: "pending_queue",
                meter: Arc::clone(&self.pending),
                states: &["queued", "claimed", "dead"],
            },
            Queue {
                id: "reply_outbox",
                meter: Arc::clone(&self.outbox),
                states: &[
                    "pending",
                    "submitting",
                    "accepted",
                    "retryable_pre_dispatch",
                    "outcome_unknown",
                    "dead",
                    "permanent_conflict",
                    "manual_review",
                ],
            },
        ]
    }

    pub fn registrations(&self) -> [Registration; 3] {
        self.queues()
            .map(|queue| queue.meter.registration(queue.id))
    }

    pub fn render(&self, text: &mut String) -> fmt::Result {
        writeln!(
            text,
            "twentyq_storage_contention_total {}",
            self.contention.load(Ordering::Relaxed)
        )?;
        for queue in self.queues() {
            queue.meter.render(queue.id, text)?;
        }
        Ok(())
    }
}

struct Total {
    worker: String,
    state: String,
    count: u64,
    oldest: i64,
}

impl Total {
    fn pending(tx: &sqlitedb::rusqlite::Transaction<'_>, now: i64) -> Result<Self, Error> {
        let mut pending = Self {
            worker: "pending_queue".into(),
            state: "ready".into(),
            count: 0,
            oldest: now,
        };
        super::due::visit(tx, now, "", |head| {
            if let super::due::Head::Ready { enqueued, .. } = head {
                pending.count += 1;
                pending.oldest = pending.oldest.min(enqueued);
            }
            true
        })?;
        Ok(pending)
    }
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
                let tx = db.unchecked_transaction()?;
                let mut query = tx.prepare_cached(include_str!("queries/backlog.sql"))?;
                let rows = query.query_map([now], |row| {
                    Ok(Total {
                        worker: row.get(0)?,
                        state: row.get(1)?,
                        count: row.get::<_, i64>(2)?.unsigned_abs(),
                        oldest: row.get(3)?,
                    })
                })?;
                let mut items = rows.collect::<Result<Vec<_>, _>>()?;
                drop(query);
                items.push(Total::pending(&tx, now)?);
                tx.commit()?;
                Ok(items)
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

#[cfg(test)]
impl Meter {
    pub(crate) fn depth(&self) -> Option<u64> {
        self.latest.lock().unwrap().snapshot.depth()
    }
}
