use sqlitedb::rusqlite::{self, OptionalExtension, Transaction, params};

use super::{Attempt, NoticeSchema};
use crate::command::Command;
use crate::message_templates::Messages;
use crate::scope::{Scope, token};
use crate::store::outbox::Payload;
use crate::store::queue::{Pending, Source};
use crate::store::{Claim, Incoming};
use crate::turn::Lane;

pub(super) struct Notice {
    source: Source,
    ordering_key: String,
}

impl NoticeSchema {
    fn inbox_key(self, body: &str, key: String) -> String {
        if self != Self::Binary
            && let Ok(message) = iris_client::webhook::decode_message(body.as_bytes())
            && let Some(mapped) = crate::store::upgrade::message_scope(&message, &key)
        {
            return token(&mapped.id());
        }
        key
    }

    fn queue_key<'a>(self, scope: &Scope, id: &'a str) -> std::borrow::Cow<'a, str> {
        if self == Self::Binary {
            id.into()
        } else {
            crate::store::upgrade::old_id(scope).into()
        }
    }
}

impl Notice {
    pub(super) fn load(
        tx: &Transaction<'_>,
        attempt: &Attempt,
        schema: NoticeSchema,
    ) -> rusqlite::Result<Option<Box<Self>>> {
        match attempt.phase.as_str() {
            "waiting" => {
                let message_token = token(&attempt.message_id);
                let query = if schema == NoticeSchema::Conditional {
                    include_str!("../queries/legacy_waiting_conditional.sql")
                } else {
                    include_str!("../queries/legacy_waiting_inbox.sql")
                };
                tx.prepare_cached(query)?
                    .query_row([&message_token], |row| {
                        let body: String = row.get(1)?;
                        Ok(Box::new(Self {
                            ordering_key: schema.inbox_key(&body, row.get(0)?),
                            source: Source::Inbox {
                                message_token: message_token.clone(),
                                body,
                                legacy_if: row.get(2)?,
                            },
                        }))
                    })
                    .optional()
            }
            "queued_waiting" => Self::queued(tx, &attempt.message_id, &attempt.payload, schema),
            _ => Ok(None),
        }
    }

    fn queued(
        tx: &Transaction<'_>,
        message_id: &str,
        raw: &str,
        schema: NoticeSchema,
    ) -> rusqlite::Result<Option<Box<Self>>> {
        let Ok(payload) = serde_json::from_str::<Payload>(raw) else {
            return Ok(None);
        };
        let Ok(scope) = Scope::new(&payload.chat_id, payload.thread_id.as_deref()) else {
            return Ok(None);
        };
        let scope_id = scope.id();
        let mut query = tx.prepare_cached(include_str!("../queries/legacy_waiting_queue.sql"))?;
        let key = schema.queue_key(&scope, &scope_id);
        let mut rows = query.query(params![key, message_id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let body: String = row.get(1)?;
        let Ok(item) = Pending::decode(&scope_id, row.get(0)?, &body) else {
            return Ok(None);
        };
        if rows.next()?.is_some() || item.is_chain_batch {
            return Ok(None);
        }
        Ok(Some(Box::new(Self {
            ordering_key: token(&scope_id),
            source: Source::Pending { scope_id, item },
        })))
    }

    pub(super) fn matches(&self, prefix: &str, id: &str, payload: &Payload) -> bool {
        let Ok(Incoming::Command(turn)) =
            Claim::decode_source(&self.source, &self.ordering_key, prefix)
        else {
            return false;
        };
        let key = match turn.command(prefix) {
            Some(Command::Start(_)) => "start.waiting",
            Some(Command::Hint(_)) => "hint.waiting",
            Some(Command::Ask(_))
                if turn.lane == Lane::Direct && turn.initial_followups().is_empty() =>
            {
                "processing.waiting"
            }
            _ => return false,
        };
        turn.message_id == id
            && turn.scope.room() == payload.chat_id
            && turn.scope.thread() == payload.thread_id.as_deref()
            && payload.kind == "waiting"
            && payload.image_sha256.is_none()
            && payload.fallback.is_none()
            && Messages::embedded(turn.scope.room()).fixed(key) == payload.text
    }
}
