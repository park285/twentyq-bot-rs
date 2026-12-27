use super::{Clock, Error, Store};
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
mod tests {
    use super::*;
    use crate::store::inbox::Record;
    use crate::store::tests::setup;
    use std::time::Duration;

    fn nonce(key: &str) -> Record {
        Record::Nonce {
            key: key.into(),
            ttl: Duration::from_mins(10),
        }
    }

    type NonceReceipt = oneshot::Receiver<Receipt<Option<i64>>>;

    fn job(key: &str, cutoff: Instant) -> (Job<Record>, NonceReceipt) {
        let (reply, rx) = oneshot::channel();
        (
            Job {
                item: Queued::new(nonce(key)),
                cutoff,
                reply,
            },
            rx,
        )
    }

    async fn check_receipts(
        early_rx: NonceReceipt,
        live_rx: NonceReceipt,
        repeat_rx: NonceReceipt,
        release: std::sync::mpsc::Sender<()>,
    ) {
        assert!(matches!(
            early_rx.await.unwrap().unwrap_err().as_ref(),
            Error::Expired
        ));
        release.send(()).unwrap();
        assert!(live_rx.await.unwrap().unwrap().is_some());
        assert!(repeat_rx.await.unwrap().unwrap().is_none());
    }

    #[tokio::test]
    async fn only_expired_jobs_fail_when_the_writer_is_busy_past_the_first_deadline() {
        let (_dir, db) = setup().await;
        let (held, entered) = oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let blocker = db.write(Priority::Normal, move |_, _| {
            held.send(()).unwrap();
            resume.recv_timeout(Duration::from_secs(4)).unwrap();
            Ok(())
        });
        let batch = async {
            entered.await.unwrap();
            let now = Instant::now();
            let (early, early_rx) = job("early", now + Duration::from_millis(40));
            let (live, live_rx) = job("live", now + Duration::from_secs(3));
            let (duplicate, repeat_rx) = job("live", live.cutoff);
            let weak = Arc::downgrade(&db);
            let write = flush(&weak, Priority::High, vec![early, live, duplicate]);
            let observe = check_receipts(early_rx, live_rx, repeat_rx, release);
            tokio::join!(write, observe);
        };
        let (result, ()) = tokio::join!(blocker, batch);
        result.unwrap();
    }

    #[tokio::test]
    async fn an_earlier_cutoff_in_the_next_batch_releases_only_waiting_requests() {
        let (_dir, db) = setup().await;
        let batch = Batch::new(&db, Priority::High);
        let (input, mut queued) = mpsc::channel(1);
        batch.input.set(input).unwrap();
        let deadline = Instant::now() + Duration::from_millis(40);
        let request = batch.insert(nonce("short"), deadline);
        let result = tokio::time::timeout(Duration::from_secs(1), request)
            .await
            .unwrap();
        assert!(matches!(result.unwrap_err().as_ref(), Error::Expired));
        let expired = queued.recv().await.unwrap();
        assert!(!expired.item.take());
        assert!(expired.reply.is_closed());

        let deadline = Instant::now() + Duration::from_millis(40);
        let request = batch.insert(nonce("active"), deadline);
        let finish = async {
            let active = queued.recv().await.unwrap();
            assert!(active.item.take());
            tokio::time::sleep_until(deadline + Duration::from_millis(20)).await;
            active.reply.send(Ok(Some(123))).unwrap();
        };
        let (result, ()) = tokio::join!(request, finish);
        assert_eq!(result.unwrap(), Some(123));
    }

    #[tokio::test]
    async fn cancelled_waiter_does_not_own_the_database_during_shutdown() {
        let (_dir, db) = setup().await;
        let batch = Batch::new(&db, Priority::High);
        let (request, rx) = job("cancelled", Instant::now() + Duration::from_secs(2));
        drop(rx);
        batch
            .input
            .get_or_init(|| batch.start())
            .send(request)
            .await
            .unwrap();
        drop(batch);
        db.write_tasks.close();
        tokio::time::timeout(Duration::from_secs(2), db.write_tasks.wait())
            .await
            .unwrap();
        assert_eq!(
            db.db
                .read(|conn| -> Result<i64, Error> {
                    Ok(conn.query_one("SELECT count(*) FROM iris_nonce", [], |row| row.get(0))?)
                })
                .await
                .unwrap(),
            0
        );
        Arc::try_unwrap(db).ok().unwrap().close().await.unwrap();
    }
}
