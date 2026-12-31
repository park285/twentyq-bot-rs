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
mod tests;
