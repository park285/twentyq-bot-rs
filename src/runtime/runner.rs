use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};

use super::{Error, Service};
use crate::bot::{self, Progress};
use crate::store::{self, Delivery};

impl Service {
    async fn wait(&self, notify: &Notify, poll: Duration) {
        tokio::select! {
            ()=self.stop.cancelled()=>(),
            ()=notify.notified()=>(),
            ()=sleep(poll)=>(),
        }
    }

    fn completed(&self, result: Result<Progress, bot::Error>) -> Result<bool, Error> {
        match result {
            Ok(Progress::Completed) => {
                self.store.activity.reply_ready.notify_one();
                self.pending.notify_one();
                Ok(true)
            }
            Ok(Progress::Quarantined) => Ok(true),
            Ok(Progress::Deferred) => {
                self.pending.notify_one();
                Ok(true)
            }
            Ok(Progress::Idle)
            | Err(
                bot::Error::Timeout | bot::Error::State(store::Error::Stale | store::Error::Fenced),
            ) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) async fn inbox_worker(self: Arc<Self>) -> Result<(), Error> {
        let worker = self.workers.inbox;
        let _running = self.store.activity.inbox.tracker.start_workers(1);
        while !self.stop.is_cancelled() {
            if !self.completed(self.bot.inbox_once(worker.budget).await)? {
                self.wait(&self.inbox, worker.poll).await;
            }
        }
        Ok(())
    }

    pub(super) async fn pending_worker(self: Arc<Self>) -> Result<(), Error> {
        let worker = self.workers.pending;
        let _running = self
            .store
            .activity
            .pending
            .tracker
            .start_workers(worker.count.get() as u64);
        let mut pool = ScopePool::default();
        while !self.stop.is_cancelled() {
            let capacity = worker.count.get();
            if pool.running.len() < capacity {
                pool.fill(&self, capacity).await?;
            }
            let interval = if pool.running.is_empty() {
                worker.poll
            } else {
                self.workers.active
            };
            pool.wait(&self, capacity, interval).await?;
        }
        while let Some(completed) = pool.running.join_next().await {
            pool.finish(&self, completed)?;
        }
        Ok(())
    }

    pub(super) async fn reply_worker(self: Arc<Self>) -> Result<(), Error> {
        let settings = self.workers.replies;
        let _running = self.store.activity.outbox.tracker.start_workers(1);
        while !self.stop.is_cancelled() {
            if self.reply_sweep().await? {
                self.wait(&self.store.activity.reply_ready, settings.poll)
                    .await;
            } else {
                tokio::task::yield_now().await;
            }
        }
        Ok(())
    }

    async fn reply_sweep(&self) -> Result<bool, Error> {
        let settings = self.workers.replies;
        let end = Instant::now() + settings.sweep;
        for _ in 0..settings.batch.get() {
            if Instant::now() >= end || self.stop.is_cancelled() {
                break;
            }
            match self.publisher.deliver_once(&self.iris).await {
                Ok(Delivery::Idle) => {
                    return Ok(true);
                }
                Ok(_) | Err(store::Error::Fenced) => (),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(false)
    }

    pub(super) async fn cleanup_worker(self: Arc<Self>) -> Result<(), Error> {
        let mut stats = Instant::now();
        while !self.stop.is_cancelled() {
            self.store.cleanup().await?;
            if Instant::now() >= stats {
                self.store.retain_statistics().await?;
                stats = Instant::now() + Duration::from_hours(24);
            }
            let _ = self
                .stop
                .run_until_cancelled(sleep(self.workers.cleanup))
                .await;
        }
        Ok(())
    }
}

type CompletedScope = (String, Result<Progress, bot::Error>);

#[derive(Default)]
struct ScopePool {
    running: JoinSet<CompletedScope>,
    active: HashSet<String>,
    after: String,
}

impl ScopePool {
    async fn fill(&mut self, service: &Arc<Service>, capacity: usize) -> Result<(), Error> {
        let limit = service.workers.scope_limit.get();
        let scopes = service.store.due_scopes(&self.after, limit).await?;
        let full_page = scopes.len() == limit as usize;
        for scope in scopes {
            if service.stop.is_cancelled() {
                return Ok(());
            }
            self.after.clone_from(&scope);
            if !self.active.insert(scope.clone()) {
                continue;
            }
            let service = Arc::clone(service);
            self.running.spawn(async move {
                let result = service
                    .bot
                    .pending_once(&scope, service.workers.pending.budget)
                    .await;
                (scope, result)
            });
            if self.running.len() == capacity {
                return Ok(());
            }
        }
        if !full_page {
            self.after.clear();
        }
        Ok(())
    }

    async fn wait(
        &mut self,
        service: &Service,
        capacity: usize,
        poll: Duration,
    ) -> Result<(), Error> {
        tokio::select! {
            Some(done)=self.running.join_next()=>self.finish(service,done),
            ()=service.stop.cancelled()=>Ok(()),
            ()=service.pending.notified(),if self.running.len()<capacity=>Ok(()),
            ()=sleep(poll),if self.running.len()<capacity=>Ok(()),
        }
    }

    fn finish(
        &mut self,
        service: &Service,
        done: Result<CompletedScope, tokio::task::JoinError>,
    ) -> Result<(), Error> {
        let (scope, result) = done.map_err(|_| Error::Task)?;
        self.active.remove(&scope);
        service.completed(result)?;
        Ok(())
    }
}
