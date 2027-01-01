use reqwest::StatusCode;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid decision configuration")]
    Config(#[from] envutil::Error),
    #[error("missing or invalid Gemini API key")]
    ApiKey,
    #[error("decision thresholds must be finite probabilities greater than zero")]
    Threshold,
    #[error("unsupported three-judge consensus policy")]
    Consensus,
    #[error("invalid decision timeout")]
    InvalidTimeout,
    #[error("invalid decision input")]
    InvalidInput,
    #[error("decision transport timed out")]
    Timeout,
    #[error("decision transport failed")]
    Transport,
    #[error("decision API returned HTTP {0}")]
    Http(StatusCode),
    #[error("decision input blocked by Google")]
    Blocked,
    #[error("decision response exceeds size limit")]
    TooLarge,
    #[error("decision response does not match the request")]
    InvalidResponse,
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Transport
        }
    }
}
