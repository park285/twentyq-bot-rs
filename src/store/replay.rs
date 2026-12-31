use std::collections::{BTreeMap, HashSet};
use std::io::{BufWriter, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlitedb::rusqlite::{Row, Statement, Transaction, params};

mod failures;
pub use failures::FailedProperty;

use super::{Clock, Error, deadline};
use crate::category::Category;
use crate::decisions::PropertyTrace;
use crate::game::Scale;
use crate::game::round::HintStage;
use crate::scope::digest;
use crate::topics::Catalog;
use crate::topics::replay::GeneratedTopic;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Player {
    pub questions: u8,
    pub wrong: u8,
    pub won: bool,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum ResultKind {
    Correct,
    Surrender,
}

impl ResultKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Correct => "CORRECT",
            Self::Surrender => "SURRENDER",
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Game {
    pub category: Category,
    pub topic_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generated_topic_v1: Option<GeneratedTopic>,
    pub result: ResultKind,
    pub players: Vec<Player>,
    pub hints: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_v1: Option<Transcript>,
}

const RETENTION: Duration = Duration::from_hours(21 * 24);

type Roles = (usize, Option<usize>);

impl Game {
    pub fn validated(mut self) -> Result<Self, &'static str> {
        let won = self.result == ResultKind::Correct;
        let valid = self.hints <= 1
            && (1..=32).contains(&self.players.len())
            && self.players.iter().filter(|p| p.won).count() == usize::from(won)
            && self.topic_sha256.is_some() == (won || self.transcript_v1.is_some())
            && self.topic_sha256.as_deref().is_none_or(valid_hash);
        if !valid {
            return Err("inconsistent player, result or topic data");
        }
        if self.questions() > crate::game::round::MAX_QUESTIONS {
            return Err("more than 40 property questions");
        }
        if let Some(topic) = self.generated_topic_v1 {
            let hash = self.topic_sha256.as_deref().ok_or("missing topic hash")?;
            self.generated_topic_v1 =
                topic.validated(self.category, hash, self.transcript_v1.is_some())?;
        } else if let Some(hash) = &self.topic_sha256
            && Catalog::archived_topic(self.category, hash).is_none()
        {
            return Err("topic is absent from the public catalog for this category");
        }
        if let Some(script) = &self.transcript_v1 {
            script.validate(&self)?;
        }
        self.roles()?;
        Ok(self)
    }

    pub fn roles(&self) -> Result<Roles, &'static str> {
        let mut unregistered = self
            .players
            .iter()
            .enumerate()
            .filter(|(_, p)| p.questions == 0 && p.wrong == 0 && !p.won)
            .map(|(index, _)| index);
        let starter = unregistered.next().unwrap_or(0);
        let hint = (self.hints == 1).then(|| unregistered.next().unwrap_or(starter));
        if unregistered.next().is_some() {
            return Err("too few actions to register all players");
        }
        Ok((starter, hint))
    }

    pub fn questions(&self) -> usize {
        self.players.iter().map(|p| usize::from(p.questions)).sum()
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Transcript {
    pub hint_after: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint_stage: Option<HintStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint_scales: Option<Vec<Scale>>,
    pub questions: Vec<Step>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub actor: usize,
    pub question: String,
    pub answer: Scale,
    pub chain: bool,
    pub trace: PropertyTrace,
}
fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn playable(text: &str) -> bool {
    !text.trim().is_empty()
        && text.trim() == text
        && !text.contains('\n')
        && !crate::guard::blocks(text)
        && matches!(
            crate::command::Question::parse(text),
            crate::command::Question::Property(_)
        )
        && crate::command::Question::Property(text)
            .checked_body(|_| false, None)
            .is_some()
}

impl Transcript {
    fn validate(&self, game: &Game) -> Result<(), &'static str> {
        if self.questions.len() != game.questions()
            || usize::from(game.hints) != usize::from(self.hint_after.is_some())
            || self.hint_after.is_some_and(|n| n > self.questions.len())
            || self.hint_stage.is_some() != self.hint_scales.is_some()
        {
            return Err("inconsistent transcript totals");
        }
        if let (Some(stage), Some(scales)) = (self.hint_stage, &self.hint_scales) {
            let max = if stage.is_narrowed() { 1 } else { 2 };
            if self.hint_after.is_none() || !(1..=max).contains(&scales.len()) {
                return Err("inconsistent hint metadata");
            }
        }
        let mut counts = vec![0usize; game.players.len()];
        let mut seen = HashSet::new();
        for step in &self.questions {
            let Some(count) = counts.get_mut(step.actor) else {
                return Err("unknown player");
            };
            let text = &step.question;
            if !playable(text) || !seen.insert(crate::game::equality_key(text)) {
                return Err("unplayable question");
            }
            if step.trace.validate(Some(step.answer)).is_err() {
                return Err("inconsistent judgment evidence");
            }
            *count += 1;
        }
        if counts
            .iter()
            .zip(&game.players)
            .any(|(&n, p)| n != usize::from(p.questions))
        {
            return Err("inconsistent player counts");
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    topic_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    generated_topic_v1: Option<GeneratedTopic>,
    transcript_v1: Transcript,
}

pub(super) fn save(
    tx: &Transaction<'_>,
    session_id: &str,
    finish: super::statistics::Finish<'_>,
    players: &BTreeMap<String, String>,
) -> Result<(), Error> {
    let round = finish.round;
    let topic_sha256 = digest(round.topic.name.trim().as_bytes());
    let Ok(generated_topic_v1) = GeneratedTopic::capture(&round.topic, &topic_sha256) else {
        return Ok(());
    };
    let mut questions = Vec::with_capacity(round.questions.len());
    for item in &round.questions {
        let Some(trace) = &item.trace else {
            return Ok(());
        };
        let Some(actor) = players.keys().position(|id| Some(id) == item.user.as_ref()) else {
            return Ok(());
        };
        questions.push(Step {
            actor,
            question: item.question.clone(),
            answer: item.answer,
            chain: item.chain,
            trace: trace.clone(),
        });
    }
    let hint = round.hints.first();
    let hint_meta = hint.and_then(|entry| entry.meta.as_ref());
    let data = Stored {
        generated_topic_v1,
        topic_sha256,
        transcript_v1: Transcript {
            hint_after: hint.map(|entry| entry.after),
            hint_stage: hint_meta.map(|meta| meta.stage),
            hint_scales: hint_meta.map(|meta| meta.scales.clone()),
            questions,
        },
    };
    tx.execute(
        include_str!("queries/save_replay.sql"),
        params![
            session_id,
            serde_json::to_string(&data).map_err(|_| Error::InvalidData)?,
            deadline(finish.now, RETENTION)?
        ],
    )?;
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub enum ReplayExport {
    Totals,
    Transcripts,
    Failures,
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("cannot read replay snapshot: {0}")]
    Snapshot(#[from] Error),
    #[error("cannot write replay file: {0}")]
    File(#[from] std::io::Error),
    #[error("cannot resolve replay snapshot: {0}")]
    Resolve(#[source] std::io::Error),
    #[error("no eligible failed questions (skipped {0})")]
    NoFailures(usize),
    #[error("no eligible games (skipped {0})")]
    Empty(usize),
}

fn players(
    query: &mut Statement<'_>,
    session: &str,
    target: &str,
    game: &Game,
) -> Result<Vec<Player>, Error> {
    let mut rows = query.query([session])?;
    let mut players = Vec::new();
    while let Some(row) = rows.next()? {
        let answer: Option<String> = row.get(2)?;
        if players.len() == 32
            || answer
                .as_deref()
                .is_some_and(|name| !name.is_empty() && name != target)
            || row.get::<_, String>(3)?.parse::<Category>().ok() != Some(game.category)
            || row.get::<_, String>(4)? != game.result.label()
            || row.get::<_, i64>(5)? != i64::from(game.hints)
            || !row.get::<_, bool>(6)?
        {
            return Err(Error::InvalidData);
        }
        players.push(Player {
            questions: count(row, 0)?,
            wrong: count(row, 1)?,
            won: answer.is_some_and(|name| !name.is_empty()),
        });
    }
    Ok(players)
}

fn count(row: &Row<'_>, column: usize) -> Result<u8, Error> {
    u8::try_from(row.get::<_, i64>(column)?).map_err(|_| Error::InvalidData)
}

fn read_game(row: &Row<'_>, logs: &mut Statement<'_>) -> Result<Game, Error> {
    let target: String = row.get(2)?;
    let result = match row.get::<_, String>(3)?.as_str() {
        "CORRECT" if !target.trim().is_empty() => ResultKind::Correct,
        "SURRENDER" if target.is_empty() => ResultKind::Surrender,
        _ => return Err(Error::InvalidData),
    };
    let mut game = Game {
        category: row
            .get::<_, String>(1)?
            .parse()
            .map_err(|_| Error::InvalidData)?,
        topic_sha256: (result == ResultKind::Correct).then(|| digest(target.trim().as_bytes())),
        generated_topic_v1: None,
        result,
        players: Vec::new(),
        hints: count(row, 6)?,
        transcript_v1: None,
    };
    if let Some(raw) = row.get::<_, Option<String>>(7)? {
        let stored: Stored = jsonv::from_str(&raw).map_err(|_| Error::InvalidData)?;
        if game
            .topic_sha256
            .as_ref()
            .is_some_and(|hash| hash != &stored.topic_sha256)
        {
            return Err(Error::InvalidData);
        }
        game.topic_sha256 = Some(stored.topic_sha256);
        game.generated_topic_v1 = stored.generated_topic_v1;
        game.transcript_v1 = Some(stored.transcript_v1);
    }
    game.players = players(logs, &row.get::<_, String>(0)?, &target, &game)?;
    if game.players.len() != usize::from(count(row, 4)?)
        || game.questions() != usize::from(count(row, 5)?)
    {
        return Err(Error::InvalidData);
    }
    if game.transcript_v1.is_none()
        && let Some(hash) = &game.topic_sha256
        && Catalog::archived_topic(game.category, hash).is_none()
    {
        game.generated_topic_v1 = Some(GeneratedTopic {
            name: target,
            place_kind: None,
        });
    }
    game.validated().map_err(|_| Error::InvalidData)
}

impl ReplayExport {
    pub fn write(self, snapshot: &Path, output: &Path) -> Result<(usize, usize), ExportError> {
        let path = snapshot
            .canonicalize()
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => ExportError::Snapshot(Error::MissingOrigin),
                _ => ExportError::Resolve(error),
            })?;
        let snapshot = path.as_path();
        if super::sidecar_non_empty(snapshot, "-wal")
            || super::sidecar_non_empty(snapshot, "-journal")
        {
            return Err(Error::WalRecoveryRequired.into());
        }
        let mut db = sqlitedb::open_immutable(snapshot).map_err(Error::from)?;
        let tx = db.transaction().map_err(Error::from)?;
        super::read_origin(&tx)?;
        super::verify_migrations(&tx)?;
        let temp = output.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        let _cleanup = core::mem::DropGuard::new(&temp, |path| {
            let _ = std::fs::remove_file(path);
        });
        let mut writer = BufWriter::new(file);
        let totals = self.export(&tx, &mut writer)?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        std::fs::hard_link(&temp, output)?;
        Ok(totals)
    }

    fn export(
        self,
        tx: &Transaction<'_>,
        writer: &mut impl Write,
    ) -> Result<(usize, usize), ExportError> {
        let sql = match self {
            Self::Totals => include_str!("queries/export_games.sql"),
            Self::Transcripts => include_str!("queries/export_replays.sql"),
            Self::Failures => return failures::export(tx, writer),
        };
        let mut sessions = tx.prepare(sql).map_err(Error::from)?;
        let mut logs = tx
            .prepare(include_str!("queries/export_players.sql"))
            .map_err(Error::from)?;
        let mut rows = if matches!(self, Self::Totals) {
            sessions.query([])
        } else {
            sessions.query([Clock::system().now()?])
        }
        .map_err(Error::from)?;
        write_rows(
            &mut rows,
            writer,
            |row| read_game(row, &mut logs),
            ExportError::Empty,
        )
    }
}

fn write_rows<T: Serialize>(
    rows: &mut sqlitedb::rusqlite::Rows<'_>,
    writer: &mut impl Write,
    mut read: impl FnMut(&Row<'_>) -> Result<T, Error>,
    empty: fn(usize) -> ExportError,
) -> Result<(usize, usize), ExportError> {
    let mut written = 0;
    let mut skipped = 0;
    while let Some(row) = rows.next().map_err(Error::from)? {
        let entry = match read(row) {
            Ok(value) => value,
            Err(Error::InvalidData) => {
                skipped += 1;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let json = serde_json::to_string(&entry).map_err(|_| Error::InvalidData)?;
        writeln!(writer, "{json}")?;
        written += 1;
    }
    if written == 0 {
        return Err(empty(skipped));
    }
    Ok((written, skipped))
}
