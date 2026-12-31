use super::*;
use tokio::time::Instant;

#[tokio::test(start_paused = true)]
async fn shutdown_waits_only_for_the_flush_budget_when_output_stalls() {
    let (log, entries) = Diagnostics::channel(2);
    log.send("pending".into());
    let start = Instant::now();
    timeout(Duration::from_millis(110), log.flush())
        .await
        .unwrap();
    assert!(start.elapsed() >= Duration::from_millis(100));
    assert!(matches!(entries.try_recv(), Ok(Entry::Line(line)) if line == "pending"));
    assert!(matches!(entries.try_recv(), Ok(Entry::Flush(done)) if done.is_closed()));
}

#[tokio::test(start_paused = true)]
async fn shutdown_skips_full_and_disconnected_queues() {
    let (log, entries) = Diagnostics::channel(1);
    let start = Instant::now();
    log.send("first".into());
    log.send("dropped".into());
    log.flush().await;
    assert!(matches!(entries.try_recv(), Ok(Entry::Line(line)) if line == "first"));
    drop(entries);
    log.send("no writer".into());
    log.flush().await;
    assert_eq!(start.elapsed(), Duration::ZERO);
}
