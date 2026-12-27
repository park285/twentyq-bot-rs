use envutil::Env;
use iris_client::webhook::Handler;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;

use crate::bot::{self, Bot, Models};
use crate::decisions::{self, Decisions};
use crate::diagnostics::LOG;
use crate::store::{self, Inbox, Publisher, Store};
use crate::vertex::{self, Vertex};
use crate::workers::{self, Workers};
use config::Config;

mod api;
mod config;
mod ingress;
mod monitor;
mod runner;
#[cfg(test)]
mod tests;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("open game templates: {0}")]
    Templates(#[from] crate::message_templates::Error),
    #[error("invalid TwentyQ runtime settings")]
    Config,
    #[error("invalid environment setting")]
    Env(#[from] envutil::Error),
    #[error(transparent)]
    Workers(#[from] workers::Error),
    #[error(transparent)]
    State(#[from] store::Error),
    #[error(transparent)]
    Bot(#[from] bot::Error),
    #[error(transparent)]
    Vertex(#[from] vertex::Error),
    #[error(transparent)]
    Decisions(#[from] decisions::Error),
    #[error("listener or shutdown signal unavailable")]
    Listener,
    #[error("service task stopped unexpectedly")]
    Task,
    #[error("shutdown deadline elapsed")]
    Drain,
}

struct Service {
    monitor: monitor::Monitor,
    api: api::Api,
    bot: Bot,
    store: Arc<Store>,
    webhook: Handler<Inbox, Inbox>,
    iris: iris_client::Client,
    publisher: Publisher,
    workers: Workers,
    inbox: Notify,
    pending: Notify,
    stop: CancellationToken,
}

struct Stores {
    game: Arc<Store>,
    templates: Arc<templates_sqlite::Snapshot>,
}

impl Stores {
    async fn open(database: &std::path::Path) -> Result<Self, Error> {
        let templates =
            crate::message_templates::load(&database.with_file_name("templates.db")).await?;
        let game = Arc::new(Store::open(database).await?);
        Ok(Self { game, templates })
    }
}

pub async fn serve(env: &Env) -> Result<(), Error> {
    let result = run(env).await;
    if let Err(error) = &result {
        LOG.send(format!("{error}\n"));
    }
    LOG.flush().await;
    result
}

async fn run(env: &Env) -> Result<(), Error> {
    let config = Config::load(env)?;
    let decisions = Decisions::configured(env, config.model_timeout)?;
    let vertex = Vertex::for_bot(env, decisions.timeout, decisions.gemini_transport())?;
    let mut term = signal(SignalKind::terminate()).map_err(|_| Error::Listener)?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(|_| Error::Listener)?;
    let shutdown = async move {
        tokio::select! {
            _=term.recv()=>(),
            _=interrupt.recv()=>(),
        }
    };
    let stores = Stores::open(&config.database).await?;
    let store = Arc::clone(&stores.game);
    let write_wait = config
        .workers
        .inbox
        .budget
        .settlement
        .saturating_mul(2)
        .max(config.workers.pending.budget.settlement.saturating_mul(2))
        .max(store::ADMISSION_TIMEOUT);
    let result = async {
        let listeners = Listeners::bind(&config).await?;
        let service = Service::new(env, config, stores, Models { decisions, vertex })?;
        let metrics = service.monitor.bind().await?;
        service.supervise(listeners, metrics, shutdown).await
    }
    .await;
    store.write_tasks.close();
    let closing = match timeout(write_wait, store.write_tasks.wait()).await {
        Ok(()) => store.close().await.map_err(Error::State),
        Err(_) => Err(Error::Drain),
    };
    result.and(closing)
}

struct Listeners {
    server: iris_h3::Server,
    probes: TcpListener,
    health: Option<TcpListener>,
}

impl Listeners {
    async fn bind(config: &Config) -> Result<Self, Error> {
        let server = iris_h3::Server::bind(&config.ingress).map_err(|_| Error::Listener)?;
        let probes = TcpListener::bind(config.probes)
            .await
            .map_err(|_| Error::Listener)?;
        let health = match config.health {
            Some(addr) => Some(TcpListener::bind(addr).await.map_err(|_| Error::Listener)?),
            None => None,
        };
        Ok(Self {
            server,
            probes,
            health,
        })
    }
}

type Tasks = JoinSet<Result<(), Error>>;

impl Service {
    fn new(env: &Env, config: Config, stores: Stores, models: Models) -> Result<Arc<Self>, Error> {
        let Stores {
            game: store,
            templates,
        } = stores;
        let bot = Bot::new(Arc::clone(&store), env, models, config.workers.queue)?
            .with_templates(templates);
        let webhook = store
            .webhook(bot.prefix(), &config.webhook)
            .map_err(|_| Error::Config)?;
        let publisher = Publisher::new(Arc::clone(&store), config.workers.replies.delivery)?
            .with_prefix(bot.prefix());
        Ok(Arc::new(Self {
            monitor: monitor::Monitor::new(env, &config.workers, &store)?,
            api: config.api,
            bot,
            store,
            webhook,
            iris: config.iris,
            publisher,
            workers: config.workers,
            inbox: Notify::new(),
            pending: Notify::new(),
            stop: CancellationToken::new(),
        }))
    }

    async fn supervise(
        self: &Arc<Self>,
        listeners: Listeners,
        metrics: Option<TcpListener>,
        shutdown: impl Future<Output = ()>,
    ) -> Result<(), Error> {
        let mut tasks = self.start_workers(listeners, metrics);
        let result = self.stop_on_exit(&mut tasks, shutdown).await;
        self.stop.cancel();
        let (close, workers) = tokio::join!(
            self.webhook.close_within(self.workers.grace),
            self.drain(&mut tasks)
        );
        self.iris.close().await;
        result
            .and(workers)
            .and_then(|()| close.map_err(|_| Error::Drain))
    }

    async fn stop_on_exit(
        &self,
        tasks: &mut Tasks,
        shutdown: impl Future<Output = ()>,
    ) -> Result<(), Error> {
        tokio::select! {
            () = shutdown => Ok(()),
            () = self.stop.cancelled() => Ok(()),
            task = tasks.join_next() => match task {
                Some(Ok(Err(error))) => Err(error),
                Some(Ok(Ok(()))) if self.stop.is_cancelled() => Ok(()),
                _ => Err(Error::Task),
            },
        }
    }

    fn start_workers(
        self: &Arc<Self>,
        listeners: Listeners,
        metrics: Option<TcpListener>,
    ) -> Tasks {
        let Listeners {
            server,
            probes,
            health,
        } = listeners;
        let mut tasks = Tasks::new();
        if let Some(health) = health {
            tasks.spawn(Arc::clone(self).listen(health, ingress::Plane::Health));
        }
        if let Some(metrics) = metrics {
            tasks.spawn(Arc::clone(self).sample_queues());
            tasks.spawn(Arc::clone(self).listen(metrics, ingress::Plane::Metrics));
        }
        tasks.spawn(Arc::clone(self).receive(server));
        tasks.spawn(Arc::clone(self).listen(probes, ingress::Plane::Main));
        tasks.spawn(Arc::clone(self).inbox_worker());
        tasks.spawn(Arc::clone(self).pending_worker());
        tasks.spawn(Arc::clone(self).reply_worker());
        tasks.spawn(Arc::clone(self).cleanup_worker());
        tasks
    }

    async fn drain(&self, tasks: &mut Tasks) -> Result<(), Error> {
        let waiting = async {
            let mut result = Ok(());
            while let Some(task) = tasks.join_next().await {
                result = result.and_then(|()| task.map_err(|_| Error::Task)?);
            }
            result
        };
        if let Ok(result) = timeout(self.drain_budget(), waiting).await {
            return result;
        }
        tasks.shutdown().await;
        Err(Error::Drain)
    }

    fn drain_budget(&self) -> Duration {
        let delivery = self.workers.replies.delivery;
        let max = self.workers.inbox.budget.attempt
            + self.workers.inbox.budget.settlement.saturating_mul(2);
        max.max(
            self.workers.pending.budget.attempt
                + self.workers.pending.budget.settlement.saturating_mul(2),
        )
        .max(delivery.timeout + delivery.finish_timeout)
        .max(Duration::from_secs(30))
            + self.workers.grace
    }

    async fn receive(self: Arc<Self>, server: iris_h3::Server) -> Result<(), Error> {
        let stop = self.stop.clone();
        let handler = move |request| Arc::clone(&self).request(request);
        let done = server
            .serve(handler, async move {
                stop.cancelled().await;
                Instant::now() + Duration::from_secs(15)
            })
            .await;
        finish_h3(done, |line| LOG.send(line))
    }
}

fn finish_h3(done: iris_h3::Drained, log: impl FnOnce(String)) -> Result<(), Error> {
    match done {
        iris_h3::Drained::Complete => Ok(()),
        iris_h3::Drained::Forced {
            requests,
            deliveries,
        } => {
            log(format!(
                "HTTP/3 shutdown forced active_requests={requests} pending_acks={deliveries}\n"
            ));
            if requests == 0 {
                Ok(())
            } else {
                Err(Error::Drain)
            }
        }
    }
}
