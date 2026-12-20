use iris_client::webhook;
use sqlitedb::Priority;
use sqlitedb::rusqlite::params;

use super::queue::{Pending, Settlement, Source};
use super::{Claim, Error, Store};
use crate::command::{Admin, Command};
use crate::scope::{Scope, token};
use crate::turn::{Input, Lane, Turn};

const PENDING_EXISTS: &str = include_str!("queries/pending_exists.sql");

pub enum Incoming {
    Command(Turn),
    Ignore,
    Discard(&'static str),
}

impl Claim {
    fn pending_turn(scope_id: &str, item: &Pending, prefix: &str) -> Result<Turn, Error> {
        let scope = Scope::from_pending(scope_id, &item.room_id, item.thread_id.as_deref())
            .ok_or(Error::Identity)?;
        let (input, lane) = match item.batch_questions.split_first() {
            Some((first, rest)) if item.is_chain_batch => (
                Input::StoredQuestion {
                    first: first.clone(),
                    rest: rest.to_vec(),
                },
                Lane::Chain {
                    condition: item.chain_condition,
                    step: item.chain_step,
                },
            ),
            None if !item.is_chain_batch => {
                (Input::restore(prefix, item.content.clone()), Lane::Queued)
            }
            _ => return Err(Error::InvalidData),
        };
        Ok(Turn {
            scope,
            message_id: item.message_id.clone(),
            user_id: item.user_id.clone(),
            sender: item.sender.clone(),
            input,
            lane,
        })
    }
    pub(crate) fn decode(&self, prefix: &str) -> Result<Incoming, Error> {
        Self::decode_source(&self.source, self.ordering_key(), prefix)
    }

    pub(super) fn decode_source(
        source: &Source,
        ordering_key: &str,
        prefix: &str,
    ) -> Result<Incoming, Error> {
        let turn = match source {
            Source::Inbox {
                message_token,
                body,
                legacy_if,
            } => {
                let Ok(message) = webhook::decode_message(body.as_bytes()) else {
                    return Ok(Incoming::Discard("invalid_payload"));
                };
                if token(&message.json.message_id) != *message_token {
                    return Err(Error::Identity);
                }
                let scope = Scope::from_message(&message, prefix).map_err(|_| Error::Identity)?;
                if token(&scope.id()) != ordering_key {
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
                Turn {
                    scope,
                    message_id: message.json.message_id,
                    user_id: message.json.user_id.trim().to_owned(),
                    sender: message.sender,
                    input: if *legacy_if {
                        Input::restore(prefix, message.msg)
                    } else {
                        Input::Message(message.msg)
                    },
                    lane: Lane::Direct,
                }
            }
            Source::Pending { scope_id, item } => Self::pending_turn(scope_id, item, prefix)?,
            Source::InvalidRow => return Err(Error::InvalidData),
        };
        if turn.lane == Lane::Queued
            && matches!(
                turn.command(prefix),
                None | Some(Command::Admin(Admin::ClearAll | Admin::ForceEnd))
            )
        {
            return Err(Error::Identity);
        }
        Ok(Incoming::Command(turn))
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

    pub(crate) async fn defer_behind_pending(
        &self,
        claim: &Claim,
        turn: &Turn,
    ) -> Result<bool, Error> {
        if turn.lane != Lane::Direct {
            return Ok(false);
        }
        let scope_id = turn.scope.id();
        let clock = self.clock.clone();
        let exists: bool = self
            .db
            .read(move |db| -> Result<bool, Error> {
                Ok(db
                    .prepare_cached(PENDING_EXISTS)?
                    .query_row(params![scope_id, clock.now()?], |row| row.get(0))?)
            })
            .await?;
        if exists {
            self.defer_inbox(claim).await?;
        }
        Ok(exists)
    }
}
