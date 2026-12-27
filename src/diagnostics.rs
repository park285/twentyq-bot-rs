use std::io::{Write, stderr};
use std::sync::{LazyLock, mpsc};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::timeout;

pub static LOG: LazyLock<Diagnostics> = LazyLock::new(|| {
    let (log, entries) = Diagnostics::channel(256);
    let _ = std::thread::Builder::new()
        .name("service-log".into())
        .spawn(move || {
            let mut output = stderr();
            for entry in entries {
                match entry {
                    Entry::Line(line) => {
                        let _ = output.write_all(line.as_bytes());
                    }
                    Entry::Flush(done) => {
                        let _ = output.flush();
                        let _ = done.send(());
                    }
                }
            }
        });
    log
});

pub enum Entry {
    Line(String),
    Flush(oneshot::Sender<()>),
}

pub struct Diagnostics(mpsc::SyncSender<Entry>);

impl Diagnostics {
    pub(crate) fn channel(capacity: usize) -> (Self, mpsc::Receiver<Entry>) {
        let (sender, entries) = mpsc::sync_channel(capacity);
        (Self(sender), entries)
    }

    pub(crate) fn send(&self, line: String) {
        let _ = self.0.try_send(Entry::Line(line));
    }

    pub(crate) async fn flush(&self) {
        let (done, completed) = oneshot::channel();
        if self.0.try_send(Entry::Flush(done)).is_ok() {
            let _ = timeout(Duration::from_millis(100), completed).await;
        }
    }
}

#[cfg(test)]
mod tests {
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
}
