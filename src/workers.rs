use std::num::{NonZeroU32, NonZeroUsize};
use std::time::Duration;

use envutil::Env;
use serde::Deserialize;
use workercontract::{CapacityMode, DurationMode, Identity, LoadedProfile, WorkerShape};

use crate::bot::Budget;
use crate::store::{DeliveryPolicy, Lifetime, QueueLimits};

pub(crate) fn model_timeout(env: &Env) -> Result<Duration, Error> {
    let seconds = env
        .parse_or("LLM_TIMEOUT_SECONDS", 60u64)
        .map_err(|_| Error::Settings)?;
    let timeout = Duration::from_secs(seconds);
    if seconds < 60 || timeout.as_nanos() > i64::MAX.unsigned_abs().into() {
        return Err(Error::Settings);
    }
    Ok(timeout)
}

const INBOX: &str = "webhook_inbox";
const PENDING: &str = "pending_queue";
const REPLY: &str = "reply_outbox";
const IDENTITY: Identity<'static> = Identity {
    service: "twentyq",
    role: "bot",
    worker_ids: &[PENDING, REPLY, INBOX],
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("worker profile does not match the TwentyQ contract")]
    Contract(#[from] workercontract::Error),
    #[error("invalid worker counts, timeouts or queue settings")]
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "u64")]
struct Millis(Duration);

impl TryFrom<u64> for Millis {
    type Error = &'static str;
    fn try_from(value: u64) -> Result<Self, Self::Error> {
        let duration = Duration::from_millis(value);
        if duration.is_zero() || duration.as_nanos() > i64::MAX.unsigned_abs().into() {
            return Err("invalid millisecond duration");
        }
        Ok(Self(duration))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InboxSettings {
    poll_interval_ms: Millis,
    settle_timeout_ms: Millis,
    lease_ms: Millis,
    cancel_grace_ms: Millis,
    retry_base_ms: Millis,
    retry_max_ms: Millis,
    max_attempts: NonZeroU32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingSettings {
    max_size: NonZeroU32,
    ttl_seconds: NonZeroU32,
    ttl_mode: Lifetime,
    cleanup_interval_ms: Millis,
    recovery_poll_ms: Millis,
    recovery_active_ms: Millis,
    recovery_scope_limit: NonZeroU32,
    claim_lease_ms: Millis,
    settlement_timeout_ms: Millis,
    max_attempts: NonZeroU32,
    retry_base_ms: Millis,
    retry_max_ms: Millis,
    dead_retention_ms: Millis,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplySettings {
    poll_interval_ms: Millis,
    sample_timeout_ms: Millis,
    sweep_budget_ms: Millis,
    lease_ms: Millis,
    finish_timeout_ms: Millis,
    base_backoff_ms: Millis,
    max_backoff_ms: Millis,
    max_attempts: NonZeroU32,
    batch_limit: NonZeroU32,
    replay_horizon_ms: Millis,
}

#[derive(Clone, Copy, Debug)]
pub struct Worker {
    pub count: NonZeroUsize,
    pub poll: Duration,
    pub budget: Budget,
}

#[derive(Clone, Copy, Debug)]
pub struct Replies {
    pub delivery: DeliveryPolicy,
    pub poll: Duration,
    pub sample: Duration,
    pub sweep: Duration,
    pub batch: NonZeroU32,
}

#[derive(Clone, Debug)]
pub struct Workers {
    pub inbox: Worker,
    pub pending: Worker,
    pub replies: Replies,
    pub queue: QueueLimits,
    pub scope_limit: NonZeroU32,
    pub active: Duration,
    pub cleanup: Duration,
    pub grace: Duration,
    pub profile: LoadedProfile,
}

impl Workers {
    pub fn from_env(env: &Env) -> Result<Self, Error> {
        Self::build(workercontract::load_profile_from(IDENTITY, env)?)
    }

    pub fn validate_llm(&self, timeout: Duration) -> Result<(), Error> {
        self.validate_model_budget(timeout, false)
    }

    pub(crate) fn validate_model_budget(
        &self,
        timeout: Duration,
        review: bool,
    ) -> Result<(), Error> {
        let review_time = if review {
            crate::vertex::REVIEW_TIMEOUT
        } else {
            Duration::ZERO
        };
        if timeout < Duration::from_secs(60)
            || [self.inbox.budget, self.pending.budget]
                .into_iter()
                .any(|budget| {
                    timeout
                        .saturating_add(review_time)
                        .saturating_add(budget.settlement.saturating_mul(2))
                        > budget.attempt
                })
        {
            return Err(Error::Settings);
        }
        Ok(())
    }

    fn build(profile: LoadedProfile) -> Result<Self, Error> {
        let [inbox_executor, pending_executor, reply_executor] = executors(&profile)?;
        let (inbox, pending, reply) = profile.decode_settings(|settings| {
            Ok((
                settings.decode::<InboxSettings>(INBOX)?,
                settings.decode::<PendingSettings>(PENDING)?,
                settings.decode::<ReplySettings>(REPLY)?,
            ))
        })?;
        if reply_executor.count.get() != 1 {
            return Err(Error::Settings);
        }
        Ok(Self {
            inbox: inbox.worker(inbox_executor, pending.dead_retention_ms.0)?,
            pending: pending.worker(pending_executor)?,
            replies: reply.validated(reply_executor.attempt)?,
            queue: QueueLimits {
                capacity: pending.max_size,
                ttl: Duration::from_secs(pending.ttl_seconds.get().into()),
                lifetime: pending.ttl_mode,
            },
            scope_limit: pending.recovery_scope_limit,
            active: pending.recovery_active_ms.0,
            cleanup: pending.cleanup_interval_ms.0,
            grace: inbox.cancel_grace_ms.0,
            profile,
        })
    }
}

#[derive(Clone, Copy)]
struct Executor {
    count: NonZeroUsize,
    attempt: Duration,
}

fn executors(profile: &LoadedProfile) -> Result<[Executor; 3], Error> {
    let workers = &profile.profile().workers;
    let plain = WorkerShape {
        capacity: CapacityMode::Unbounded,
        attempt_timeout: DurationMode::Fixed,
        max_age: DurationMode::None,
    };
    let jobs = WorkerShape {
        max_age: DurationMode::PerJob,
        ..plain
    };
    let shapes = [(INBOX, plain), (PENDING, jobs), (REPLY, jobs)];
    if !workercontract::shape_problems(workers, &shapes).is_empty()
        || workers.values().any(|w| !w.executor.enabled)
    {
        return Err(Error::Settings);
    }
    let executor = |name| {
        let worker = workers.get(name).ok_or(Error::Settings)?;
        let count = NonZeroUsize::new(worker.executor.configured_workers).ok_or(Error::Settings)?;
        let timeout = worker
            .executor
            .attempt_timeout
            .fixed_duration()
            .ok_or(Error::Settings)?;
        Ok::<_, Error>(Executor {
            count,
            attempt: timeout,
        })
    };

    Ok([executor(INBOX)?, executor(PENDING)?, executor(REPLY)?])
}

impl InboxSettings {
    fn worker(&self, executor: Executor, dead_retention: Duration) -> Result<Worker, Error> {
        let budget = Budget {
            attempt: executor.attempt,
            lease: self.lease_ms.0,
            settlement: self.settle_timeout_ms.0,
            dead_retention,
            retry_base: self.retry_base_ms.0,
            retry_max: self.retry_max_ms.0,
            max_attempts: self.max_attempts,
        };
        budget.validate().map_err(|_| Error::Settings)?;
        Ok(Worker {
            count: executor.count,
            poll: self.poll_interval_ms.0,
            budget,
        })
    }
}

impl PendingSettings {
    fn worker(&self, executor: Executor) -> Result<Worker, Error> {
        let budget = Budget {
            attempt: executor.attempt,
            lease: self.claim_lease_ms.0,
            settlement: self.settlement_timeout_ms.0,
            dead_retention: self.dead_retention_ms.0,
            retry_base: self.retry_base_ms.0,
            retry_max: self.retry_max_ms.0,
            max_attempts: self.max_attempts,
        };
        if budget
            .attempt
            .saturating_add(budget.settlement.saturating_mul(2))
            > budget.lease
        {
            return Err(Error::Settings);
        }
        budget.validate().map_err(|_| Error::Settings)?;
        Ok(Worker {
            count: executor.count,
            poll: self.recovery_poll_ms.0,
            budget,
        })
    }
}

impl ReplySettings {
    fn validated(&self, timeout: Duration) -> Result<Replies, Error> {
        let delivery = DeliveryPolicy {
            lease: self.lease_ms.0,
            timeout,
            finish_timeout: self.finish_timeout_ms.0,
            horizon: self.replay_horizon_ms.0,
            max_attempts: self.max_attempts,
            retry_base: self.base_backoff_ms.0,
            retry_max: self.max_backoff_ms.0,
        };
        if self.sample_timeout_ms >= self.poll_interval_ms
            || self.sweep_budget_ms > self.poll_interval_ms
            || self.batch_limit.get() > 200
        {
            return Err(Error::Settings);
        }
        delivery.validate().map_err(|_| Error::Settings)?;
        Ok(Replies {
            delivery,
            poll: self.poll_interval_ms.0,
            sample: self.sample_timeout_ms.0,
            sweep: self.sweep_budget_ms.0,
            batch: self.batch_limit,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    const FILE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/worker-profile.json"
    );

    fn parse(value: &Value) -> Result<Workers, Error> {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("workers.json");
        std::fs::write(&file, value.to_string()).unwrap();
        Workers::from_env(&Env::from_pairs([(workercontract::PROFILE_FILE_ENV, file)]))
    }

    #[test]
    fn existing_profile_supplies_queue_lifetimes_and_independent_budgets() {
        let workers =
            Workers::from_env(&Env::from_pairs([(workercontract::PROFILE_FILE_ENV, FILE)]))
                .unwrap();
        assert_eq!(workers.inbox.count.get(), 16);
        assert_eq!(workers.inbox.budget.attempt, Duration::from_secs(85));
        assert_eq!(workers.inbox.budget.lease, Duration::from_secs(30));
        assert_queue_lifetimes(&workers);
    }

    fn assert_queue_lifetimes(workers: &Workers) {
        assert_eq!(workers.pending.count.get(), 4);
        assert_eq!(workers.queue.capacity.get(), 5);
        assert_eq!(workers.queue.lifetime, Lifetime::Row);
        assert_eq!(
            workers.pending.budget.dead_retention,
            Duration::from_hours(192)
        );
        assert_eq!(
            workers.replies.delivery.horizon,
            iris_client::REPLY_AUTOMATIC_REPLAY_HORIZON
        );
    }

    #[test]
    fn model_deadline_fits_both_inbox_and_pending_attempts() {
        let workers =
            Workers::from_env(&Env::from_pairs([(workercontract::PROFILE_FILE_ENV, FILE)]))
                .unwrap();
        workers.validate_llm(Duration::from_secs(60)).unwrap();
        workers
            .validate_model_budget(Duration::from_secs(60), true)
            .unwrap();
        assert!(
            workers
                .validate_model_budget(Duration::from_secs(64), true)
                .is_err()
        );
        assert!(workers.validate_llm(Duration::from_secs(59)).is_err());
        assert!(workers.validate_llm(Duration::from_secs(76)).is_err());
    }

    #[test]
    fn invalid_runtime_settings_stop_before_a_listener_or_database_is_opened() {
        let source: Value = serde_json::from_str(&std::fs::read_to_string(FILE).unwrap()).unwrap();
        for (path, wrong) in [
            ("/service", json!("other")),
            (
                "/workers/reply_outbox/executor/configured_workers",
                json!(2),
            ),
            (
                "/workers/webhook_inbox/queue/max_age/mode",
                json!("per_job"),
            ),
            ("/workers/webhook_inbox/settings/max_attempts", json!(0)),
            ("/workers/webhook_inbox/settings/lease_ms", json!(100)),
            ("/workers/pending_queue/settings/retry_max_ms", json!(200)),
            (
                "/workers/pending_queue/settings/ttl_mode",
                json!("unexpected"),
            ),
            (
                "/workers/pending_queue/settings/recovery_poll_ms",
                json!(-1),
            ),
            ("/workers/reply_outbox/settings/batch_limit", json!(201)),
            (
                "/workers/reply_outbox/settings/replay_horizon_ms",
                json!(518_400_001),
            ),
            (
                "/workers/reply_outbox/settings/sample_timeout_ms",
                json!(30_000),
            ),
            (
                "/workers/reply_outbox/settings/sweep_budget_ms",
                json!(30_001),
            ),
            (
                "/workers/reply_outbox/settings/finish_timeout_ms",
                json!(15_001),
            ),
        ] {
            let mut value = source.clone();
            *value.pointer_mut(path).unwrap() = wrong;
            assert!(parse(&value).is_err(), "{path}");
        }
    }

    #[test]
    fn invalid_settlement_and_lease_headroom_are_rejected() {
        let source: Value = serde_json::from_str(&std::fs::read_to_string(FILE).unwrap()).unwrap();
        for (path, wrong) in [
            (
                "/workers/webhook_inbox/settings/settle_timeout_ms",
                json!(10_000),
            ),
            (
                "/workers/pending_queue/settings/claim_lease_ms",
                json!(94_999),
            ),
        ] {
            let mut value = source.clone();
            *value.pointer_mut(path).unwrap() = wrong;
            assert!(parse(&value).is_err(), "{path}");
        }
    }

    #[test]
    fn unknown_workers_and_misspelled_settings_are_invalid() {
        let source: Value = serde_json::from_str(&std::fs::read_to_string(FILE).unwrap()).unwrap();
        let mut retired = source.clone();
        retired["workers"]["player_registration"] = source["workers"]["pending_queue"].clone();
        assert!(parse(&retired).is_err());
        let mut extra = source;
        extra["workers"][PENDING]["settings"]["retry_Base_ms"] = 1000.into();
        assert!(parse(&extra).is_err());
    }
}
