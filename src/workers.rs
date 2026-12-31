use std::num::{NonZeroU32, NonZeroUsize};
use std::time::Duration;

use envutil::Env;
use serde::Deserialize;
use workercontract::{CapacityMode, DurationMode, Identity, LoadedProfile, WorkerShape};

use crate::bot::Budget;
use crate::store::DeliveryPolicy;

const INBOX: &str = "webhook_inbox";
const REPLY: &str = "reply_outbox";
const IDENTITY: Identity<'static> = Identity {
    service: "twentyq",
    role: "bot",
    worker_ids: &[REPLY, INBOX],
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("worker profile does not match the TwentyQ contract")]
    Contract(#[from] workercontract::Error),
    #[error("invalid worker counts or timeouts")]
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
    cleanup_interval_ms: Millis,
    recovery_active_ms: Millis,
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
    pub replies: Replies,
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
        let budget = self.inbox.budget;
        if timeout < crate::model::MIN_TIMEOUT
            || timeout
                .saturating_add(crate::model::REVIEW_TIMEOUT)
                .saturating_add(budget.settlement.saturating_mul(2))
                > budget.attempt
        {
            return Err(Error::Settings);
        }
        Ok(())
    }

    fn build(profile: LoadedProfile) -> Result<Self, Error> {
        let [inbox_executor, reply_executor] = executors(&profile)?;
        let (inbox, reply) = profile.decode_settings(|settings| {
            Ok((
                settings.decode::<InboxSettings>(INBOX)?,
                settings.decode::<ReplySettings>(REPLY)?,
            ))
        })?;
        if reply_executor.count.get() != 1 {
            return Err(Error::Settings);
        }
        Ok(Self {
            inbox: inbox.worker(inbox_executor)?,
            replies: reply.validated(reply_executor.attempt)?,
            active: inbox.recovery_active_ms.0,
            cleanup: inbox.cleanup_interval_ms.0,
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

fn executors(profile: &LoadedProfile) -> Result<[Executor; 2], Error> {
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
    let shapes = [(INBOX, plain), (REPLY, jobs)];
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

    Ok([executor(INBOX)?, executor(REPLY)?])
}

impl InboxSettings {
    fn worker(&self, executor: Executor) -> Result<Worker, Error> {
        let budget = Budget {
            attempt: executor.attempt,
            lease: self.lease_ms.0,
            settlement: self.settle_timeout_ms.0,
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
mod tests;
