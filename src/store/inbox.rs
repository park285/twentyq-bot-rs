use std::sync::Arc;
use std::time::Duration;

use super::Clock;
use super::batch::{Batch, Operation};
use envutil::SecretString;
use iris_client::webhook::{
    Admission, BoxError, Handler, Message, MessageAdmitter, SetOnceNonceStore,
};
use sqlitedb::Priority;
use sqlitedb::rusqlite::{Transaction, params};
use tokio::time::Instant;
use workercontract::AdmissionResult;

use super::{ADMISSION_TIMEOUT, Error, Store, deadline};
use crate::scope::{Scope, token};

const NONCE_TIMEOUT: Duration = Duration::from_millis(200);
const ADMIT: &str = include_str!("queries/admit.sql");
const NONCE: &str = include_str!("queries/nonce.sql");

#[derive(Clone)]
pub struct Inbox {
    store: Arc<Store>,
    prefix: Arc<str>,
    nonces: Arc<Batch<Record>>,
    messages: Arc<Batch<Record>>,
}

pub(super) enum Record {
    Nonce {
        key: String,
        ttl: Duration,
    },
    Message {
        id: String,
        ordering_key: String,
        payload: String,
    },
}

impl Operation for Record {
    type Output = bool;
    fn apply(&self, tx: &Transaction<'_>, clock: &Clock) -> Result<bool, Error> {
        let now = clock.now()?;
        let rows = match self {
            Self::Nonce { key, ttl } => {
                tx.prepare_cached(NONCE)?
                    .execute(params![key, deadline(now, *ttl)?, now])?
            }
            Self::Message {
                id,
                ordering_key,
                payload,
            } => tx
                .prepare_cached(ADMIT)?
                .execute(params![id, ordering_key, payload, now])?,
        };
        Ok(rows == 1)
    }
}

impl Store {
    pub fn webhook(
        self: &Arc<Self>,
        prefix: &str,
        key: &SecretString,
    ) -> Result<Handler<Inbox, Inbox>, BoxError> {
        if prefix.trim().is_empty() || key.expose().trim().is_empty() {
            return Err(Error::Identity.into());
        }
        let inbox = Inbox {
            store: Arc::clone(self),
            prefix: prefix.trim().into(),
            nonces: Batch::new(self, Priority::High),
            messages: Batch::new(self, Priority::Normal),
        };
        Ok(Handler::builder(inbox.clone(), inbox)
            .token(key.expose().to_owned())
            .nonce_timeout(NONCE_TIMEOUT)
            .admit_timeout(ADMISSION_TIMEOUT)
            .build()?)
    }
}

impl MessageAdmitter for Inbox {
    async fn admit_message(
        &self,
        message: &Message,
        body: &bytes::Bytes,
    ) -> Result<Admission, BoxError> {
        let cutoff = Instant::now() + ADMISSION_TIMEOUT;
        let scope = Scope::from_message(message, &self.prefix)?;
        let id = message.json.message_id.trim();
        if id.is_empty() {
            return Err(Error::Identity.into());
        }
        let message_id = token(id);
        let ordering_key = token(&scope.id());
        let payload = std::str::from_utf8(body)?.to_owned();
        let result = self
            .messages
            .insert(
                Record::Message {
                    id: message_id,
                    ordering_key,
                    payload,
                },
                cutoff,
            )
            .await
            .map(|inserted| {
                if inserted {
                    Admission::Accepted
                } else {
                    Admission::AlreadyAdmitted
                }
            });
        self.store
            .activity
            .inbox
            .totals
            .record_admission(match &result {
                Ok(Admission::Accepted) => AdmissionResult::Accepted,
                Ok(Admission::AlreadyAdmitted) => AdmissionResult::Duplicate,
                Err(error) if matches!(error.as_ref(), Error::CommitUnknown(_)) => {
                    AdmissionResult::OutcomeUnknown
                }
                _ => AdmissionResult::Failed,
            });
        Ok(result?)
    }
}

impl SetOnceNonceStore for Inbox {
    async fn is_duplicate(&self, key: &str, ttl: Duration) -> Result<bool, BoxError> {
        let cutoff = Instant::now() + NONCE_TIMEOUT;
        let key = key.to_owned();
        let inserted = self
            .nonces
            .insert(Record::Nonce { key, ttl }, cutoff)
            .await?;
        Ok(!inserted)
    }
}
