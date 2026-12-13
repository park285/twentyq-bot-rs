use super::Clock;
use super::batch::{Batch as WriteBatch, Operation};
use std::sync::Arc;
use std::time::Duration;

use sqlitedb::rusqlite::fallible_iterator::FallibleIterator;
use sqlitedb::rusqlite::{Batch, OptionalExtension, Transaction, params};

use super::queue::{self, Admission, Pending, Settlement};
use super::snapshot::{self, HistoryItem, Secret};
use super::{Claim, Error, FailurePolicy, QueueLimits, Store, deadline, outbox, statistics};
use crate::command::{Condition, Participation};
use crate::game::Verdict;
use crate::game::round::{Change, Guess, Round};
use crate::turn::{Plan, Turn};

const SAVE_COMPLETION: &str = include_str!("queries/save_completion.sql");
const RELEASE_COMPLETION: &str = include_str!("queries/release_completion.sql");
const ROLLBACK_COMPLETION: &str = include_str!("queries/rollback_completion.sql");
const CURRENT: &str = include_str!("queries/round_current.sql");
const PLAYER: &str = include_str!("queries/round_player.sql");
const REMOVE: &str = include_str!("queries/round_remove.sql");
const RESET: &str = include_str!("queries/reset_scope.sql");
const CLEAR_PENDING: &str = include_str!("queries/clear_pending.sql");
const SAVE_ROUND: &str = include_str!("queries/save_round.sql");
const SAVE_CATEGORY: &str = include_str!("queries/save_category.sql");
const SAVE_HINT: &str = include_str!("queries/save_hint.sql");
const SAVE_HISTORY: &str = include_str!("queries/save_history.sql");
const SAVE_BALLOT: &str = include_str!("queries/save_ballot.sql");
const SAVE_COOLDOWN: &str = include_str!("queries/save_cooldown.sql");
const SAVE_WRONG: &str = include_str!("queries/save_wrong.sql");
const SAVE_PANEL: &str = include_str!("queries/save_panel.sql");
const SAVE_PLAYER: &str = include_str!("queries/save_player.sql");
const TOUCH_SENDER: &str = include_str!("queries/touch_sender.sql");
const START_STATS: &str = include_str!("queries/start_stats.sql");
const SAVE_TOPIC: &str = include_str!("queries/save_topic.sql");
const TRIM_TOPICS: &str = include_str!("queries/trim_topics.sql");
const SESSION_TTL: Duration = Duration::from_hours(12);
const VOTE_TTL: Duration = Duration::from_secs(120);
const GUESS_TTL: Duration = Duration::from_secs(30);

fn json(value: &impl serde::Serialize) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|_| Error::InvalidData)
}

struct JudgmentRecord {
    consensus: String,
    votes: String,
}

fn judgment_record(decision: &Guess) -> Result<Option<JudgmentRecord>, Error> {
    let result = decision.verdict();
    let model = crate::decisions::MODEL;
    let (consensus, votes) = match decision {
        Guess::Exact => return Ok(None),
        Guess::Judged(crate::decisions::PrimaryGuess::Panel(panel)) => (
            serde_json::json!({"result":result,"model":model,"judges":panel}),
            json(&[panel.identity, panel.alias, panel.boundary])?,
        ),
        Guess::Judged(crate::decisions::PrimaryGuess::Definite { evidence, .. }) => (
            serde_json::json!({"result":result,"model":model,"judges":evidence}),
            json(&evidence.votes())?,
        ),
        Guess::Reviewed(review) => {
            let candidate = review.primary.candidate();
            let mut record = serde_json::json!({
                "model":review.model, "judges":review.votes, "candidate":candidate
            });
            let key = if candidate == Some(result) {
                "confirmed"
            } else {
                "decided"
            };
            record[key] = serde_json::json!(result);
            (
                serde_json::json!({"result":result,"model":model,"judges":review.primary,"review":record}),
                json(&review.primary.votes())?,
            )
        }
    };
    Ok(Some(JudgmentRecord {
        consensus: json(&consensus)?,
        votes,
    }))
}

fn remove(tx: &Transaction<'_>, id: &str) -> Result<(), Error> {
    let mut statements = Batch::new(tx, REMOVE);
    while let Some(mut stmt) = statements.next()? {
        stmt.execute([id])?;
    }
    Ok(())
}

pub(super) fn clear(tx: &Transaction<'_>, id: &str) -> Result<(), Error> {
    remove(tx, id)?;
    let mut statements = Batch::new(tx, RESET);
    while let Some(mut stmt) = statements.next()? {
        stmt.execute([id])?;
    }
    Ok(())
}

struct Apply<'a> {
    tx: &'a Transaction<'a>,
    id: String,
    turn: &'a Turn,
    now: i64,
    expires: i64,
}

impl Apply<'_> {
    fn verify(&self, round: Option<&Round>, change: &Change) -> Result<(), Error> {
        let current: Option<i64> = self
            .tx
            .prepare_cached(CURRENT)?
            .query_row(params![self.id, self.now], |row| row.get(0))
            .optional()?;
        if current != round.map(|r| r.created_at) || round.is_some_and(|r| r.expires_at <= self.now)
        {
            return Err(Error::Stale);
        }
        if matches!(change, Change::Ballot(_) | Change::Surrender)
            && let Some(round) = round
            && (snapshot::ballot(self.tx, &self.id, self.now)? != round.ballot
                || snapshot::players(self.tx, &self.id, self.now)? != round.players)
        {
            return Err(Error::Stale);
        }
        Ok(())
    }

    fn register(&self, participation: Participation) -> Result<(), Error> {
        let user = &self.turn.user_id;
        let sender = self.turn.sender.as_deref().unwrap_or_default().trim();
        match participation {
            Participation::None => (),
            Participation::UpdateNickname => {
                self.tx
                    .execute(TOUCH_SENDER, params![self.id, user, sender, self.now])?;
            }
            Participation::Register => {
                let present: bool = self
                    .tx
                    .query_row(PLAYER, params![self.id, user], |r| r.get(0))?;
                self.tx.execute(
                    SAVE_PLAYER,
                    params![self.id, user, sender, self.expires, self.now],
                )?;
                if !present {
                    let room = self.turn.scope.room();
                    self.tx.execute(
                        START_STATS,
                        params![statistics::player_id(room, user), room, user, self.now],
                    )?;
                }
            }
        }
        Ok(())
    }

    fn finish(&self, round: &Round, correct: bool) -> Result<(), Error> {
        statistics::complete(
            self.tx,
            statistics::Finish {
                turn: self.turn,
                round,
                correct,
                now: self.now,
            },
        )?;
        for (scope, category) in [("global", ""), ("category", round.topic.category.key())] {
            self.tx.execute(
                SAVE_TOPIC,
                params![
                    self.id,
                    scope,
                    category,
                    round.topic.name,
                    self.expires,
                    self.now
                ],
            )?;
            self.tx
                .execute(TRIM_TOPICS, params![self.id, scope, category])?;
        }
        remove(self.tx, &self.id)
    }

    fn guess(&self, round: &Round, guess: &str, decision: &Guess) -> Result<(), Error> {
        let user = &self.turn.user_id;
        if self.tx.execute(
            SAVE_COOLDOWN,
            params![self.id, user, deadline(self.now, GUESS_TTL)?, self.now],
        )? != 1
        {
            return Err(Error::Stale);
        }
        let result = decision.verdict();
        if let Some(JudgmentRecord { consensus, votes }) = judgment_record(decision)? {
            let verdict = match result {
                Verdict::Accept => "ACCEPT",
                Verdict::Close => "CLOSE",
                Verdict::Reject => "REJECT",
            };
            self.tx.execute(
                SAVE_PANEL,
                params![
                    self.id,
                    user,
                    round.topic.name,
                    guess,
                    verdict,
                    consensus,
                    votes,
                    self.expires,
                    self.now
                ],
            )?;
        }
        if result == Verdict::Accept {
            self.finish(round, true)?;
        } else {
            self.tx.execute(
                SAVE_WRONG,
                params![self.id, user, guess, self.expires, self.now],
            )?;
        }
        Ok(())
    }

    fn queue(
        &self,
        remaining: Vec<String>,
        chain_condition: Condition,
        limits: QueueLimits,
    ) -> Result<(), Error> {
        if !remaining.is_empty() {
            let item = Pending {
                user_id: self.turn.user_id.clone(),
                content: String::new(),
                room_id: self.turn.scope.room().to_owned(),
                message_id: self.turn.message_id.clone(),
                thread_id: self.turn.scope.thread().map(str::to_owned),
                sender: Some(self.turn.display_name().to_owned()),
                is_chain_batch: true,
                batch_questions: remaining,
                chain_condition,
                chain_step: 0,
            };
            if !matches!(
                queue::enqueue(self.tx, &item, limits, self.now)?,
                Admission::Queued(_)
            ) {
                return Err(Error::Stale);
            }
        }
        Ok(())
    }

    fn record(&self, history: &HistoryItem) -> Result<(), Error> {
        self.tx.execute(
            SAVE_HISTORY,
            params![self.id, json(history)?, self.expires, self.now],
        )?;
        Ok(())
    }

    fn start(&self, topic: &crate::game::Topic) -> Result<(), Error> {
        remove(self.tx, &self.id)?;
        let secret = Secret {
            target: topic.name.clone(),
            category: topic.category,
            intro: "스무고개를 시작합니다".into(),
            description: json(&topic.details)?,
        };
        self.tx.execute(
            SAVE_ROUND,
            params![self.id, json(&secret)?, self.expires, self.now],
        )?;
        self.tx.execute(
            SAVE_CATEGORY,
            params![self.id, topic.category.key(), self.expires, self.now],
        )?;
        Ok(())
    }

    fn hint(&self, text: &str) -> Result<(), Error> {
        if self
            .tx
            .execute(SAVE_HINT, params![self.id, self.expires, self.now])?
            != 1
        {
            return Err(Error::Stale);
        }
        self.record(&HistoryItem {
            question_number: -1,
            question: "힌트 #1".into(),
            answer: text.to_owned(),
            is_chain: false,
            user_id: None,
            thought_signature: None,
        })?;
        Ok(())
    }

    fn try_change(
        &self,
        plan: &Plan,
        round: Option<&Round>,
        pending_id: Option<i64>,
    ) -> Result<CommitOutcome, Error> {
        if pending_id.is_some() && matches!(plan.change, Change::Clear | Change::ForceEnd) {
            return Err(Error::Identity);
        }
        if !plan.change.completed() {
            self.change(plan, round)?;
            return Ok(CommitOutcome::Applied);
        }
        self.tx.execute_batch(SAVE_COMPLETION)?;
        match self.change(plan, round) {
            Err(Error::CompletionConflict | Error::InvalidData) => {
                self.tx.execute_batch(ROLLBACK_COMPLETION)?;
                Ok(CommitOutcome::Conflict)
            }
            Err(error) => Err(error),
            Ok(()) => {
                self.tx.execute_batch(RELEASE_COMPLETION)?;
                Ok(CommitOutcome::Applied)
            }
        }
    }

    fn ballot(&self, vote: &crate::game::round::Ballot) -> Result<(), Error> {
        if !vote.valid() {
            return Err(Error::InvalidData);
        }
        self.tx.execute(
            SAVE_BALLOT,
            params![
                self.id,
                json(vote)?,
                deadline(vote.created_at, VOTE_TTL)?,
                self.now
            ],
        )?;
        Ok(())
    }

    fn change(&self, plan: &Plan, round: Option<&Round>) -> Result<(), Error> {
        if let Change::Start(topic) = &plan.change {
            if round.is_some() {
                return Err(Error::Stale);
            }
            self.start(topic)?;
            return self.register(plan.participation);
        }
        if round.is_some() {
            self.register(plan.participation)?;
        }
        match &plan.change {
            Change::None | Change::Start(_) => (),
            Change::Clear => clear(self.tx, &self.id)?,
            Change::Ballot(vote) => self.ballot(vote)?,
            Change::Surrender => self.finish(round.ok_or(Error::Stale)?, false)?,
            Change::ForceEnd => {
                self.finish(round.ok_or(Error::Stale)?, false)?;
                self.tx.execute(CLEAR_PENDING, [&self.id])?;
            }
            Change::Guess { text, result } => {
                self.guess(round.ok_or(Error::Stale)?, text, result)?;
            }
            Change::Hint(text) => {
                self.hint(text)?;
            }
            Change::Question(answer) => {
                let count = round.ok_or(Error::Stale)?.questions.len();
                self.record(&HistoryItem {
                    question_number: i64::try_from(count + 1).map_err(|_| Error::InvalidData)?,
                    question: answer.question.clone(),
                    answer: answer.answer.text().to_owned(),
                    is_chain: answer.chain,
                    user_id: answer.user.clone(),
                    thought_signature: None,
                })?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    Applied,
    Conflict,
}

pub struct GameCommit {
    pub claim: Claim,
    pub turn: Turn,
    pub round: Option<Round>,
    pub plan: Plan,
}

type Admissions = Option<Vec<workercontract::AdmissionResult>>;

struct Prepared {
    game: GameCommit,
    replies: Vec<outbox::Staged>,
    limits: QueueLimits,
    retention: Duration,
    timeout: Duration,
}

impl Operation for Prepared {
    type Output = Result<Admissions, Error>;

    fn write_deadline(&self, cutoff: tokio::time::Instant) -> tokio::time::Instant {
        cutoff.min(tokio::time::Instant::now() + self.timeout)
    }

    fn apply(&self, tx: &Transaction<'_>, clock: &Clock) -> Result<Self::Output, Error> {
        tx.execute_batch(include_str!("queries/game_savepoint.sql"))?;
        match self.settle(tx, clock) {
            Ok(result) => {
                tx.execute_batch(include_str!("queries/game_release.sql"))?;
                Ok(Ok(result))
            }
            Err(error) if tx.is_autocommit() || error.is_contention() => Err(error),
            Err(error) if error.is_row_constraint() => self.revert_conflict(tx, clock),
            Err(error) => {
                tx.execute_batch(include_str!("queries/game_rollback.sql"))?;
                Ok(Err(error))
            }
        }
    }
}

impl Prepared {
    fn revert_conflict(
        &self,
        tx: &Transaction<'_>,
        clock: &Clock,
    ) -> Result<Result<Admissions, Error>, Error> {
        tx.execute_batch(include_str!("queries/game_revert.sql"))?;
        match self.game.claim.conflict(tx, clock, self.retention) {
            Ok(()) => {
                tx.execute_batch(include_str!("queries/game_release.sql"))?;
                Ok(Ok(None))
            }
            Err(conflict) if tx.is_autocommit() || conflict.is_contention() => Err(conflict),
            Err(conflict) => {
                tx.execute_batch(include_str!("queries/game_rollback.sql"))?;
                Ok(Err(conflict))
            }
        }
    }
    fn settle(&self, tx: &Transaction<'_>, clock: &Clock) -> Result<Admissions, Error> {
        let GameCommit {
            claim,
            turn,
            round,
            plan,
        } = &self.game;
        let now = clock.now()?;
        claim.check(tx, now)?;
        let id = turn.scope.id();
        if claim.ordering_key() != crate::scope::token(&id) {
            return Err(Error::Identity);
        }
        let apply = Apply {
            tx,
            id,
            turn,
            now,
            expires: deadline(now, SESSION_TTL)?,
        };
        apply.verify(round.as_ref(), &plan.change)?;
        if apply.try_change(plan, round.as_ref(), claim.pending_id())? == CommitOutcome::Conflict {
            claim.conflict(tx, clock, self.retention)?;
            return Ok(None);
        }
        apply.queue(plan.remaining.clone(), plan.chain_condition, self.limits)?;
        let admitted = outbox::stage(tx, turn, &self.replies, now)?;
        let action = if plan.continue_chain {
            Settlement::Continue
        } else {
            Settlement::Complete
        };
        claim.settle(tx, clock, action)?;
        Ok(Some(admitted))
    }
}

pub struct GameWriter {
    store: Arc<Store>,
    jobs: Arc<WriteBatch<Prepared>>,
}

impl GameWriter {
    pub(crate) fn new(store: &Arc<Store>) -> Self {
        Self {
            store: Arc::clone(store),
            jobs: WriteBatch::new(store, sqlitedb::Priority::High),
        }
    }

    pub(crate) async fn commit(
        &self,
        game: GameCommit,
        limits: QueueLimits,
        policy: FailurePolicy,
    ) -> Result<CommitOutcome, Error> {
        let replies = outbox::prepare(&game.turn, &game.plan.replies)?;
        let queued = !game.plan.remaining.is_empty() || game.plan.continue_chain;
        let cutoff = tokio::time::Instant::now()
            .checked_add(policy.timeout.saturating_mul(2))
            .ok_or(Error::Time)?;
        let request = Prepared {
            timeout: policy.timeout,
            game,
            replies,
            limits,
            retention: policy.dead_retention,
        };
        let admitted = self
            .jobs
            .insert(request, cutoff)
            .await
            .map_err(|err| Arc::try_unwrap(err).unwrap_or_else(Error::Shared))??;
        let Some(admitted) = admitted else {
            return Ok(CommitOutcome::Conflict);
        };
        self.store.record_admission(queued, admitted);
        Ok(CommitOutcome::Applied)
    }
}

impl Store {
    fn record_admission(&self, queued: bool, admitted: Vec<workercontract::AdmissionResult>) {
        if queued {
            self.activity
                .pending
                .totals
                .record_admission(workercontract::AdmissionResult::Accepted);
        }
        for state in admitted {
            self.activity.outbox.totals.record_admission(state);
        }
    }
}
