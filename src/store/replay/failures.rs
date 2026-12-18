use super::{Clock, Error, ExportError, RETENTION, deadline, playable, valid_hash, write_rows};
use crate::category::Category;
use crate::decisions::FailedJudgment;
use crate::game::{Scale, round::Round};
use crate::scope::digest;
use crate::turn::Lane;
use serde::{Deserialize, Serialize};
use sqlitedb::rusqlite::{Transaction, params};
use std::io::Write;

type History = Vec<(String, Scale)>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailedProperty {
    pub(in crate::store) category: Category,
    pub(in crate::store) topic_sha256: String,
    pub(in crate::store) after: usize,
    pub(in crate::store) history: Option<History>,
    pub(in crate::store) question: String,
    pub(in crate::store) chain: bool,
    pub(in crate::store) failure_v1: FailedJudgment,
}

impl FailedProperty {
    pub(crate) fn new(
        round: &Round,
        question: &str,
        lane: Lane,
        failure_v1: FailedJudgment,
    ) -> Self {
        let history = round
            .questions
            .iter()
            .map(|q| {
                q.trace.as_ref()?;
                Some((q.question.clone(), q.answer))
            })
            .collect();
        Self {
            category: round.topic.category,
            topic_sha256: digest(round.topic.name.trim().as_bytes()),
            after: round.questions.len(),
            history,
            question: question.into(),
            chain: matches!(lane, Lane::Chain { .. }),
            failure_v1,
        }
    }

    pub(crate) fn save(&self, tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
        let data = serde_json::to_string(self).map_err(|_| Error::InvalidData)?;
        tx.execute(
            include_str!("../queries/save_replay_failure.sql"),
            params![data, deadline(now, RETENTION)?],
        )?;
        Ok(())
    }

    fn valid_history(&self) -> bool {
        let Some(items) = &self.history else {
            return self.after > 0;
        };
        let mut seen = std::collections::HashSet::new();
        seen.insert(crate::game::equality_key(&self.question));
        items.len() == self.after
            && items
                .iter()
                .all(|(q, _)| playable(q) && seen.insert(crate::game::equality_key(q)))
    }

    pub(in crate::store) fn read(data: &str) -> Result<Self, Error> {
        let entry: Self = jsonv::from_str(data).map_err(|_| Error::InvalidData)?;
        if !valid_hash(&entry.topic_sha256)
            || !playable(&entry.question)
            || entry.after >= crate::game::round::MAX_QUESTIONS
            || !entry.valid_history()
            || !entry.failure_v1.valid()
        {
            return Err(Error::InvalidData);
        }
        Ok(entry)
    }
}

pub(super) fn export(
    tx: &Transaction<'_>,
    writer: &mut impl Write,
) -> Result<(usize, usize), ExportError> {
    let mut stmt = tx
        .prepare(include_str!("../queries/export_failures.sql"))
        .map_err(Error::from)?;
    let mut rows = stmt.query([Clock::system().now()?]).map_err(Error::from)?;
    write_rows(
        &mut rows,
        writer,
        |row| FailedProperty::read(&row.get::<_, String>(0)?),
        ExportError::NoFailures,
    )
}
