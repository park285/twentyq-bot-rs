use crate::{bot, decisions, store, vertex, workers};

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
    #[error("listener or shutdown signal unavailable: {0}")]
    Listen(#[source] std::io::Error),
    #[error("ingress listener unavailable: {0}")]
    Ingress(#[source] iris_h3::Error),
    #[error("service task stopped unexpectedly")]
    Task,
    #[error("shutdown deadline elapsed")]
    Drain,
}
