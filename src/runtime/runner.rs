use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until};

use super::{Error, Service};
use crate::bot::{self, Progress};
use crate::store;

impl Service {
    async fn wait(&self, notify: &Notify, poll: Duration) {
        tokio::select! {
            ()=self.stop.cancelled()=>(),
            ()=notify.notified()=>(),
            ()=sleep(poll)=>(),
        }
    }

    pub(super) fn completed(&self, result: Result<Progress, bot::Error>) -> Result<bool, Error> {
        match result {
            Ok(Progress::Completed) => {
                self.store.activity.reply_ready.notify_one();
                Ok(true)
            }
            Ok(Progress::Quarantined) => Ok(true),
            Ok(Progress::Idle) | Err(bot::Error::Timeout) => Ok(false),
            Err(bot::Error::State(ref error))
                if error.is_fenced_or_stale() || self.store.record_contention(error) =>
            {
                Ok(false)
            }
            Err(error) => Err(error.into()),
        }
    }

    pub(super) async fn drain_games(
        &self,
        mut pool: JoinSet<Result<Progress, bot::Error>>,
        mut result: Result<(), Error>,
    ) -> Result<(), Error> {
        if result.is_err() {
            self.stop.cancel();
        }
        while let Some(done) = pool.join_next().await {
            let next = done
                .map_err(|_| Error::Task)
                .and_then(|job| self.completed(job))
                .map(|_| ());
            result = result.and(next);
        }
        result
    }

    async fn fill_inbox(
        self: &Arc<Self>,
        pool: &mut JoinSet<Result<Progress, bot::Error>>,
    ) -> Result<(), Error> {
        let worker = self.workers.inbox;
        let available = worker.count.get() - pool.len();
        if available == 0 {
            return Ok(());
        }
        let claims = match self
            .store
            .claim_heads(worker.budget.lease, available, self.stop.clone())
            .await
        {
            Err(ref err) if self.store.record_contention(err) => return Ok(()),
            result => result?,
        };
        for claim in claims {
            let service = Arc::clone(self);
            pool.spawn(async move { service.bot.run(claim, worker.budget).await });
        }
        Ok(())
    }

    async fn wait_inbox(
        &self,
        pool: &mut JoinSet<Result<Progress, bot::Error>>,
    ) -> Result<(), Error> {
        let worker = self.workers.inbox;
        let has_space = pool.len() < worker.count.get();
        tokio::select! {
            Some(done)=pool.join_next()=>{self.completed(done.map_err(|_|Error::Task)?)?;},
            ()=self.stop.cancelled()=>return Ok(()),
            ()=self.inbox.notified(),if has_space=>(),
            ()=sleep(worker.poll),if has_space=>(),
        }
        while let Some(done) = pool.try_join_next() {
            self.completed(done.map_err(|_| Error::Task)?)?;
        }
        Ok(())
    }

    pub(super) async fn inbox_worker(self: Arc<Self>) -> Result<(), Error> {
        let worker = self.workers.inbox;
        let _running = self
            .store
            .activity
            .inbox
            .tracker
            .start_workers(worker.count.get() as u64);
        let mut pool = JoinSet::new();
        let result = async {
            while !self.stop.is_cancelled() {
                self.fill_inbox(&mut pool).await?;
                self.wait_inbox(&mut pool).await?;
            }
            Ok(())
        }
        .await;
        self.drain_games(pool, result).await
    }

    pub(super) async fn reply_worker(self: Arc<Self>) -> Result<(), Error> {
        let settings = self.workers.replies;
        let _running = self.store.activity.outbox.tracker.start_workers(1);
        while !self.stop.is_cancelled() {
            match self.reply_sweep().await? {
                ReplySweep::Idle => {
                    self.wait(&self.store.activity.reply_ready, settings.poll)
                        .await;
                }
                ReplySweep::Contended => {
                    self.wait(&self.store.activity.reply_ready, self.workers.active)
                        .await;
                }
                ReplySweep::IrisUnavailable => {
                    self.stop
                        .run_until_cancelled(sleep(Duration::from_secs(2)))
                        .await;
                }
                ReplySweep::Full => tokio::task::yield_now().await,
            }
        }
        Ok(())
    }

    async fn reply_sweep(&self) -> Result<ReplySweep, Error> {
        match self.publisher.has_due().await {
            Ok(false) => return Ok(ReplySweep::Idle),
            Err(error) if self.store.record_contention(&error) => return Ok(ReplySweep::Contended),
            Err(error) => return Err(error.into()),
            Ok(true) => {}
        }
        let ready = match self.stop.run_until_cancelled(self.iris.ping()).await {
            None => return Ok(ReplySweep::Idle),
            Some(Err(_)) => {
                self.store
                    .activity
                    .iris_probe_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                false
            }
            Some(Ok(())) => true,
        };
        let settings = self.workers.replies;
        let limit = store::Sweep {
            remaining: settings.batch.get(),
            end: Instant::now() + settings.sweep,
            stop: self.stop.clone(),
        };
        let result = if ready {
            self.publisher.sweep(&self.iris, limit).await.map(|idle| {
                if idle {
                    ReplySweep::Idle
                } else {
                    ReplySweep::Full
                }
            })
        } else {
            self.publisher
                .expire_due(limit)
                .await
                .map(|()| ReplySweep::IrisUnavailable)
        };
        match result {
            Ok(sweep) => Ok(sweep),
            Err(ref err) if err.is_fenced() || self.store.record_contention(err) => {
                Ok(ReplySweep::Contended)
            }
            Err(err) => Err(err.into()),
        }
    }

    pub(super) fn next_cleanup(
        &self,
        result: Result<store::Cleanup, store::Error>,
        interval: Duration,
    ) -> Result<Instant, Error> {
        let retry = self.workers.active.min(self.workers.cleanup);
        let delay = match result {
            Ok(report) if report.backlogged == 0 => interval,
            Ok(_) => retry,
            Err(ref error) if self.store.record_contention(error) => retry,
            Err(error) => return Err(error.into()),
        };
        Ok(Instant::now() + delay)
    }

    pub(super) async fn cleanup_worker(self: Arc<Self>) -> Result<(), Error> {
        let mut runtime = Instant::now();
        let mut stats = runtime;
        while !self.stop.is_cancelled() {
            if Instant::now() >= runtime {
                runtime = self.next_cleanup(self.store.cleanup().await, self.workers.cleanup)?;
            }
            if !self.stop.is_cancelled() && Instant::now() >= stats {
                stats = self.next_cleanup(
                    self.store.retain_statistics().await,
                    Duration::from_hours(24),
                )?;
            }
            let _ = self
                .stop
                .run_until_cancelled(sleep_until(runtime.min(stats)))
                .await;
        }
        Ok(())
    }
}

enum ReplySweep {
    Idle,
    Full,
    Contended,
    IrisUnavailable,
}
