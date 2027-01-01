use std::fmt::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Instant, SystemTime};

use workercontract::{
    Counters, ExecutorTracker, QueueScope, QueueSnapshot, QueueSnapshotErrorCode, QueueTarget,
    QueueValues, Registration, SampleTime, Totals,
};

pub(super) type Counts = Vec<(&'static str, u64)>;

pub(super) struct Queue {
    pub(super) id: &'static str,
    pub(super) meter: Arc<Meter>,
    pub(super) states: &'static [&'static str],
}

const WEBHOOK_STATUSES: [u16; 7] = [200, 400, 401, 408, 413, 415, 503];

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

    pub(super) fn update(&self, result: Option<(QueueValues, Counts)>, at: SampleTime) {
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

struct WebhookMetrics {
    started: SystemTime,
    responses: [AtomicU64; WEBHOOK_STATUSES.len() + 1],
    last_accepted_ms: Mutex<Option<i64>>,
}

impl Default for WebhookMetrics {
    fn default() -> Self {
        Self {
            started: SystemTime::now(),
            responses: Default::default(),
            last_accepted_ms: Mutex::new(None),
        }
    }
}

#[derive(Default)]
pub struct Activity {
    pub(super) sample: RwLock<()>,
    webhook: WebhookMetrics,
    pub iris_probe_failures: AtomicU64,
    pub contention: AtomicU64,
    pub reply_ready: tokio::sync::Notify,
    pub inbox: Arc<Meter>,
    pub outbox: Arc<Meter>,
}

impl Activity {
    pub(crate) fn webhook_response(&self, status: http::StatusCode) {
        let index = WEBHOOK_STATUSES
            .iter()
            .position(|&code| code == status.as_u16())
            .unwrap_or(WEBHOOK_STATUSES.len());
        self.webhook.responses[index].fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn webhook_accepted(&self, created_at: i64) {
        let mut latest = self
            .webhook
            .last_accepted_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *latest = (*latest).max(Some(created_at));
    }

    fn render_webhook(&self, text: &mut String) -> fmt::Result {
        if let Ok(start) = self.webhook.started.duration_since(SystemTime::UNIX_EPOCH) {
            writeln!(
                text,
                "twentyq_webhook_counter_start_timestamp_seconds {}.{:03}",
                start.as_secs(),
                start.subsec_millis()
            )?;
        }
        for (index, count) in self.webhook.responses.iter().enumerate() {
            text.push_str("twentyq_webhook_responses_total{status=\"");
            match WEBHOOK_STATUSES.get(index) {
                Some(code) => write!(text, "{code}")?,
                None => text.push_str("other"),
            }
            writeln!(text, "\"}} {}", count.load(Ordering::Relaxed))?;
        }
        let latest = *self
            .webhook
            .last_accepted_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(ms) = latest {
            writeln!(
                text,
                "twentyq_webhook_last_accepted_timestamp_seconds {}.{:03}",
                ms / 1000,
                ms % 1000
            )?;
        }
        Ok(())
    }

    pub(crate) fn with_sample<T>(&self, read: impl FnOnce() -> T) -> T {
        let _guard = self.sample.read().unwrap_or_else(PoisonError::into_inner);
        read()
    }

    pub(super) fn queues(&self) -> [Queue; 2] {
        [
            Queue {
                id: "webhook_inbox",
                meter: Arc::clone(&self.inbox),
                states: &["pending", "processing", "completed", "manual_review"],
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

    pub fn registrations(&self) -> [Registration; 2] {
        self.queues()
            .map(|queue| queue.meter.registration(queue.id))
    }

    pub fn render(&self, text: &mut String) -> fmt::Result {
        self.render_webhook(text)?;
        writeln!(
            text,
            "twentyq_reply_iris_probe_failures_total {}",
            self.iris_probe_failures.load(Ordering::Relaxed)
        )?;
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

#[cfg(test)]
mod tests;
