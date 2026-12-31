use super::*;
use crate::store::inbox::Record;
use crate::store::tests::setup;
use std::assert_matches;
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
    assert_matches!(
        early_rx.await.unwrap().unwrap_err().as_ref(),
        Error::Expired
    );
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
    assert_matches!(result.unwrap_err().as_ref(), Error::Expired);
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
