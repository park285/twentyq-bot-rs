use super::{clock::Clock, connection::Store, error::Error};
use sqlitedb::rusqlite::Transaction;
use sqlitedb::{Priority, WriteOptions};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, timeout_at};

const LIMIT: usize = 128;

pub(super) enum Applied<T> {
    Pending(T),
    RolledBack(Error),
}

pub(super) trait Operation: Send + Sync + 'static {
    type Output: Send + 'static;
    fn write_deadline(&self, cutoff: Instant) -> Instant {
        cutoff
    }
    fn apply(&self, tx: &Transaction<'_>, clock: &Clock) -> Result<Applied<Self::Output>, Error>;
}

type Receipt<T> = Result<T, Arc<Error>>;

struct Queued<T> {
    record: T,
    waiting: AtomicBool,
    rollback: OnceLock<Arc<Error>>,
}

impl<T> Queued<T> {
    fn new(record: T) -> Arc<Self> {
        Arc::new(Self {
            record,
            waiting: AtomicBool::new(true),
            rollback: OnceLock::new(),
        })
    }

    fn take(&self) -> bool {
        self.waiting.swap(false, Ordering::Relaxed)
    }
}

struct Job<T: Operation> {
    item: Arc<Queued<T>>,
    cutoff: Instant,
    reply: oneshot::Sender<Receipt<T::Output>>,
}

pub(super) struct Batch<T: Operation> {
    input: OnceLock<mpsc::Sender<Job<T>>>,
    store: Weak<Store>,
    priority: Priority,
}

impl<T: Operation> Batch<T> {
    pub(super) fn new(store: &Arc<Store>, priority: Priority) -> Arc<Self> {
        Arc::new(Self {
            input: OnceLock::new(),
            store: Arc::downgrade(store),
            priority,
        })
    }

    fn start(&self) -> mpsc::Sender<Job<T>> {
        let (send, receive) = mpsc::channel(LIMIT);
        if let Some(owner) = self.store.upgrade() {
            owner
                .write_tasks
                .spawn(drain(self.store.clone(), self.priority, receive));
        }
        send
    }

    pub(super) async fn insert(&self, record: T, cutoff: Instant) -> Receipt<T::Output> {
        let (reply, mut result) = oneshot::channel();
        let closed = || Arc::new(Error::Database(sqlitedb::Error::Closed));
        let expired = || Arc::new(Error::Expired);
        let input = self.input.get_or_init(|| self.start());
        let item = Queued::new(record);
        let job = Job {
            item: Arc::clone(&item),
            cutoff,
            reply,
        };
        timeout_at(cutoff, input.send(job))
            .await
            .map_err(|_| expired())?
            .map_err(|_| closed())?;
        match timeout_at(cutoff, &mut result).await {
            Ok(receipt) => receipt.map_err(|_| closed())?,
            Err(_) if item.take() => Err(expired()),
            Err(_) => result.await.map_err(|_| closed())?,
        }
    }
}

async fn drain<T: Operation>(
    store: Weak<Store>,
    priority: Priority,
    mut input: mpsc::Receiver<Job<T>>,
) {
    loop {
        let mut jobs = Vec::new();
        if input.recv_many(&mut jobs, LIMIT).await == 0 {
            break;
        }
        jobs.retain(|job| job.item.take());
        flush(&store, priority, jobs).await;
    }
}

fn expire<T: Operation>(jobs: &mut Vec<Job<T>>) {
    let now = Instant::now();
    for job in jobs.extract_if(.., |job| job.reply.is_closed() || job.cutoff <= now) {
        let _ = job.reply.send(Err(Arc::new(Error::Expired)));
    }
}

fn deliver_rollbacks<T: Operation>(jobs: &mut Vec<Job<T>>) {
    for job in jobs.extract_if(.., |job| job.item.rollback.get().is_some()) {
        let error = Arc::clone(job.item.rollback.get().expect("rolled back"));
        drop(job.item);
        let _ = job.reply.send(Err(error));
    }
}

async fn flush<T: Operation>(store: &Weak<Store>, priority: Priority, mut jobs: Vec<Job<T>>) {
    loop {
        expire(&mut jobs);
        let Some(end) = jobs
            .iter()
            .map(|job| job.item.record.write_deadline(job.cutoff))
            .min()
        else {
            return;
        };
        let Some(db) = store.upgrade() else { return };
        let options = WriteOptions {
            priority,
            deadline: Some(end),
        };
        let records: Vec<_> = jobs.iter().map(|job| Arc::clone(&job.item)).collect();
        let committed = db
            .write_with(options, move |tx, clock| {
                let mut pending = Vec::with_capacity(records.len());
                for item in records {
                    match item.record.apply(tx, clock)? {
                        Applied::Pending(value) => pending.push(value),
                        Applied::RolledBack(error) => item
                            .rollback
                            .set(Arc::new(error))
                            .expect("rolled-back jobs leave the batch before retry"),
                    }
                }
                Ok(pending)
            })
            .await;
        drop(db);
        deliver_rollbacks(&mut jobs);
        match committed {
            Ok(inserted) => {
                for (job, value) in jobs.into_iter().zip(inserted) {
                    let _ = job.reply.send(Ok(value));
                }
            }
            Err(err) if err.is_contention() => {
                if Instant::now() < end {
                    tokio::time::sleep_until(
                        end.min(Instant::now() + std::time::Duration::from_millis(10)),
                    )
                    .await;
                }
                continue;
            }
            Err(err) => {
                let error = Arc::new(err);
                for job in jobs {
                    let _ = job.reply.send(Err(Arc::clone(&error)));
                }
            }
        }
        return;
    }
}

#[cfg(test)]
mod tests;
