use iris_client::webhook;
use sqlitedb::Priority;

use super::queue::{Claim, Settlement, Source};
use super::{connection::Store, error::Error};
use crate::scope::{Scope, token};
use crate::turn::Turn;

pub enum Incoming {
    Command(Turn),
    Ignore,
    Discard(&'static str),
}

impl Claim {
    pub(crate) fn decode(&self, prefix: &str) -> Result<Incoming, Error> {
        let Source::Inbox {
            message_token,
            body,
        } = &self.source
        else {
            return Err(Error::InvalidData);
        };
        let Ok(message) = webhook::decode_message(body.as_bytes()) else {
            return Ok(Incoming::Discard("invalid_payload"));
        };
        if token(&message.json.message_id) != *message_token {
            return Err(Error::Identity);
        }
        let scope = Scope::from_message(&message, prefix).map_err(|_| Error::Identity)?;
        if token(&scope.id()) != self.ordering_key() {
            return Err(Error::Identity);
        }
        if !matches!(message.json.message_type.as_str(), "" | "1") {
            return Ok(Incoming::Ignore);
        }
        if message.msg.trim().is_empty() {
            return Ok(Incoming::Discard("missing_content"));
        }
        if message.json.user_id.trim().is_empty() {
            return Ok(Incoming::Discard("missing_user_id"));
        }
        Ok(Incoming::Command(Turn {
            scope,
            message_id: message.json.message_id,
            user_id: message.json.user_id.trim().to_owned(),
            sender: message.sender,
            text: message.msg,
        }))
    }
}

impl Store {
    pub(crate) async fn ignore(
        &self,
        claim: Claim,
        reason: Option<&'static str>,
    ) -> Result<(), Error> {
        self.write(Priority::High, move |tx, clock| {
            claim.settle(
                tx,
                clock,
                reason.map_or(Settlement::Complete, Settlement::Discard),
            )
        })
        .await
    }
}
