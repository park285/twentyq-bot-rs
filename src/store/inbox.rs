use std::sync::Arc;
use std::time::Duration;

use super::Clock;
use super::batch::{Applied, Batch, Operation};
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
    nonce_timeout: Duration,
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
    type Output = Option<i64>;
    fn apply(&self, tx: &Transaction<'_>, clock: &Clock) -> Result<Applied<Self::Output>, Error> {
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
        Ok(Applied::Pending((rows == 1).then_some(now)))
    }
}

impl Store {
    pub fn webhook(
        self: &Arc<Self>,
        prefix: &str,
        key: &SecretString,
    ) -> Result<Handler<Inbox, Inbox>, BoxError> {
        self.build_webhook(prefix, key, NONCE_TIMEOUT)
    }

    #[cfg(test)]
    pub(super) fn fixture_webhook(
        self: &Arc<Self>,
        prefix: &str,
        key: &SecretString,
    ) -> Result<Handler<Inbox, Inbox>, BoxError> {
        self.build_webhook(prefix, key, ADMISSION_TIMEOUT)
    }

    fn build_webhook(
        self: &Arc<Self>,
        prefix: &str,
        key: &SecretString,
        nonce_timeout: Duration,
    ) -> Result<Handler<Inbox, Inbox>, BoxError> {
        if prefix.trim().is_empty() || key.expose().trim().is_empty() {
            return Err(Error::Identity.into());
        }
        let inbox = Inbox {
            store: Arc::clone(self),
            prefix: prefix.trim().into(),
            nonce_timeout,
            nonces: Batch::new(self, Priority::High),
            messages: Batch::new(self, Priority::High),
        };
        Ok(Handler::builder(inbox.clone(), inbox)
            .token(key.expose().to_owned())
            .without_nonce_timeout()
            .without_admit_timeout()
            .build()?)
    }
}

struct AdmissionGuard<'a> {
    totals: &'a workercontract::Counters,
    recorded: bool,
}

impl<'a> AdmissionGuard<'a> {
    const fn new(totals: &'a workercontract::Counters) -> Self {
        Self {
            totals,
            recorded: false,
        }
    }

    fn record(&mut self, result: AdmissionResult) {
        self.totals.record_admission(result);
        self.recorded = true;
    }
}

impl Drop for AdmissionGuard<'_> {
    fn drop(&mut self) {
        if !self.recorded {
            self.totals
                .record_admission(AdmissionResult::OutcomeUnknown);
        }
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
        let mut guard = AdmissionGuard::new(&self.store.activity.inbox.totals);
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
                if let Some(created_at) = inserted {
                    self.store.activity.webhook_accepted(created_at);
                    Admission::Accepted
                } else {
                    Admission::AlreadyAdmitted
                }
            });
        guard.record(match &result {
            Ok(Admission::Accepted) => AdmissionResult::Accepted,
            Ok(Admission::AlreadyAdmitted) => AdmissionResult::Duplicate,
            Err(error) if error.commit_unknown() => AdmissionResult::OutcomeUnknown,
            _ => AdmissionResult::Failed,
        });
        Ok(result?)
    }
}

impl SetOnceNonceStore for Inbox {
    async fn is_duplicate(&self, key: &str, ttl: Duration) -> Result<bool, BoxError> {
        let cutoff = Instant::now() + self.nonce_timeout;
        let key = key.to_owned();
        let inserted = self
            .nonces
            .insert(Record::Nonce { key, ttl }, cutoff)
            .await?;
        Ok(inserted.is_none())
    }
}
