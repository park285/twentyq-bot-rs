use iris_client::webhook;
use sqlitedb::Priority;
use sqlitedb::rusqlite::params;

use super::queue::{Pending, Settlement, Source};
use super::{Claim, Error, Store};
use crate::command::{Admin, Command};
use crate::scope::{Scope, token};
use crate::turn::{Lane, Turn};

const PENDING_EXISTS: &str = include_str!("queries/pending_exists.sql");

pub enum Incoming {
    Command(Turn),
    Ignore,
    Discard(&'static str),
}

impl Claim {
    fn pending_turn(scope_id: &str, item: &Pending) -> Result<Turn, Error> {
        let scope = Scope::from_pending(scope_id, &item.room_id, item.thread_id.as_deref())
            .ok_or(Error::Identity)?;
        let (content, lane, chain_rest) = match item.batch_questions.split_first() {
            Some((first, rest)) if item.is_chain_batch => (
                first.clone(),
                Lane::Chain {
                    more: !rest.is_empty(),
                    condition: item.chain_condition,
                    step: item.chain_step,
                },
                rest.to_vec(),
            ),
            None if !item.is_chain_batch => (item.content.clone(), Lane::Queued, Vec::new()),
            _ => return Err(Error::InvalidData),
        };
        Ok(Turn {
            scope,
            message_id: item.message_id.clone(),
            user_id: item.user_id.clone(),
            sender: item.sender.clone(),
            content,
            lane,
            chain_rest,
        })
    }
    pub(crate) fn decode(&self, prefix: &str) -> Result<Incoming, Error> {
        let turn = match &self.source {
            Source::Inbox {
                message_token,
                body,
            } => {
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
                Turn {
                    scope,
                    message_id: message.json.message_id,
                    user_id: message.json.user_id.trim().to_owned(),
                    sender: message.sender,
                    content: message.msg,
                    lane: Lane::Direct,
                    chain_rest: Vec::new(),
                }
            }
            Source::Pending { scope_id, item } => Self::pending_turn(scope_id, item)?,
            Source::InvalidPending => return Err(Error::InvalidData),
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
