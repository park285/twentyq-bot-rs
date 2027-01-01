use crate::ErrorKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid Claude Messages request")]
    InvalidRequest,
    #[error("invalid Claude Messages response")]
    InvalidResponse,
    #[error("Claude returned no visible text")]
    EmptyText,
    #[error("Claude did not finish the message")]
    Incomplete,
    #[error("Claude declined the request")]
    Refused,
    #[error("Claude reached a token limit")]
    Limit,
    #[error("Claude returned a provider error")]
    Provider,
}

impl Error {
    pub const fn kind(&self) -> ErrorKind {
        match self {
            Self::InvalidRequest => ErrorKind::InvalidRequest,
            Self::InvalidResponse | Self::EmptyText => ErrorKind::InvalidResponse,
            Self::Incomplete => ErrorKind::Incomplete,
            Self::Refused => ErrorKind::Refused,
            Self::Limit => ErrorKind::Limit,
            Self::Provider => ErrorKind::Provider,
        }
    }
}
