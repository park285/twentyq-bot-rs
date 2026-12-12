use std::sync::Arc;
use std::time::Duration;

use envutil::SecretString;
use iris_client::webhook::{
    Admission, BoxError, Handler, Message, MessageAdmitter, SetOnceNonceStore,
};
use sqlitedb::WriteOptions;
use sqlitedb::rusqlite::params;
use tokio::time::Instant;
use workercontract::AdmissionResult;

use super::{Error, Store, deadline};
use crate::scope::{Scope, token};

const NONCE_TIMEOUT: Duration = Duration::from_millis(200);
const ADMISSION_TIMEOUT: Duration = Duration::from_secs(10);
const ADMIT: &str = include_str!("queries/admit.sql");
const NONCE: &str = include_str!("queries/nonce.sql");

#[derive(Clone)]
pub struct Inbox {
    store: Arc<Store>,
    prefix: Arc<str>,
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
            .store
            .write_with(
                WriteOptions {
                    deadline: Some(cutoff),
                    ..WriteOptions::default()
                },
                move |tx, clock| {
                    let inserted = tx.execute(
                        ADMIT,
                        params![message_id, ordering_key, payload, clock.now()?],
                    )?;
                    Ok(if inserted == 1 {
                        Admission::Accepted
                    } else {
                        Admission::AlreadyAdmitted
                    })
                },
            )
            .await;
        self.store
            .activity
            .inbox
            .totals
            .record_admission(match &result {
                Ok(Admission::Accepted) => AdmissionResult::Accepted,
                Ok(Admission::AlreadyAdmitted) => AdmissionResult::Duplicate,
                Err(Error::CommitUnknown(_)) => AdmissionResult::OutcomeUnknown,
                _ => AdmissionResult::Failed,
            });
        Ok(result?)
    }
}

impl SetOnceNonceStore for Inbox {
    async fn is_duplicate(&self, key: &str, ttl: Duration) -> Result<bool, BoxError> {
        let cutoff = Instant::now() + NONCE_TIMEOUT;
        let key = key.to_owned();
        let checked = self
            .store
            .write_with(
                WriteOptions {
                    deadline: Some(cutoff),
                    ..WriteOptions::default()
                },
                move |tx, clock| {
                    let now = clock.now()?;
                    Ok(tx.execute(NONCE, params![key, deadline(now, ttl)?, now])? == 0)
                },
            )
            .await;
        Ok(checked?)
    }
}
