#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ErrorKind {
    #[error("invalid provider request")]
    InvalidRequest,
    #[error("invalid provider response")]
    InvalidResponse,
    #[error("incomplete provider response")]
    Incomplete,
    #[error("provider refused the request")]
    Refused,
    #[error("provider output limit reached")]
    Limit,
    #[error("provider reported an error")]
    Provider,
}
