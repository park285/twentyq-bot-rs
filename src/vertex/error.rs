use envutil::ReadError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid generation configuration")]
    Config,
    #[error("Vertex authentication failed")]
    Auth,
    #[error("Vertex credentials file rejected: {}", reason(.0))]
    Credentials(#[source] ReadError),
    #[error("generation request failed")]
    Transport,
    #[error("generation deadline elapsed")]
    Timeout,
    #[error("generation returned HTTP {0}")]
    Http(reqwest::StatusCode),
    #[error("incomplete or invalid generation response")]
    InvalidStream,
    #[error("generation was blocked by the provider policy")]
    Blocked,
    #[error("generation stopped at the output token limit")]
    Truncated,
    #[error("generation response exceeds the bound")]
    TooLarge,
    #[error("generation output did not meet the task contract")]
    InvalidOutput,
    #[error("topic selection exhausted")]
    Exhausted,
}

impl From<reqwest::Error> for Error {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            Self::Timeout
        } else {
            Self::Transport
        }
    }
}

fn reason(error: &ReadError) -> String {
    match error {
        ReadError::Io { source, .. } => format!("{error}: {source}"),
        _ => error.to_string(),
    }
}
