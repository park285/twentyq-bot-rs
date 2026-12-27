use super::Clock;
use super::batch::{Applied, Batch as WriteBatch, Operation};
use std::sync::Arc;
use std::time::Duration;

use sqlitedb::rusqlite::fallible_iterator::FallibleIterator;
use sqlitedb::rusqlite::{Batch, OptionalExtension, Transaction, params};

use super::queue::{self, Admission, Conflict, Review, Settlement, Submission};
use super::snapshot::{self, HistoryItem, Secret};
use super::{Claim, Error, FailurePolicy, QueueLimits, Store, deadline, outbox, statistics};
use crate::command::Participation;
use crate::game::Verdict;
use crate::game::judgment::PrimaryGuess;
use crate::game::round::{Change, Guess, HintMeta, Round};
use crate::turn::{FollowUp, Mutation, Plan, Session, Turn};

const SAVE_COMPLETION: &str = include_str!("queries/save_completion.sql");
const RELEASE_COMPLETION: &str = include_str!("queries/release_completion.sql");
const ROLLBACK_COMPLETION: &str = include_str!("queries/rollback_completion.sql");
const CURRENT: &str = include_str!("queries/round_current.sql");
const PLAYER: &str = include_str!("queries/round_player.sql");
const REMOVE: &str = include_str!("queries/round_remove.sql");
const RESET: &str = include_str!("queries/reset_scope.sql");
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
    let model = crate::model::DECISION_MODEL;
    let (consensus, votes) = match decision {
        Guess::Exact => return Ok(None),
        Guess::Judged(PrimaryGuess::Panel(panel)) => (
            serde_json::json!({"result":result,"model":model,"judges":panel}),
            json(&[panel.identity, panel.alias, panel.boundary])?,
        ),
        Guess::Judged(PrimaryGuess::Definite { evidence, .. }) => (
            serde_json::json!({"result":result,"model":model,"judges":evidence}),
            json(&evidence.votes())?,
        ),
        Guess::Reviewed(review) => {
            let candidate = review.primary.candidate();
            let mut record = serde_json::json!({
                "model":review.model, "judges":review.votes, "candidate":candidate
            });
            let key = if review.confirmed() {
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
    received_at: i64,
    capture: bool,
    expires: i64,
    retention: Duration,
}

impl Apply<'_> {
    fn verify(&self, session: &Session, change: &Change) -> Result<(), Error> {
        if matches!(session, Session::Independent) {
            return match change {
                Change::None | Change::Clear => Ok(()),
                _ => Err(Error::InvalidData),
            };
        }
        let round = session.round();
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
                self.tx.execute(
                    TOUCH_SENDER,
                    params![self.id, user, sender, self.now, self.received_at],
                )?;
            }
            Participation::Register => {
                let present: bool = self
                    .tx
                    .query_row(PLAYER, params![self.id, user], |r| r.get(0))?;
                self.tx.execute(
                    SAVE_PLAYER,
                    params![
                        self.id,
                        user,
                        sender,
                        self.expires,
                        self.now,
                        self.received_at
                    ],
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
                capture: self.capture,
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

    fn queue(&self, next: &FollowUp<Submission>, limits: QueueLimits) -> Result<Settlement, Error> {
        match next {
            FollowUp::Finish => Ok(Settlement::Complete),
            FollowUp::Continue => Ok(Settlement::Continue),
            FollowUp::Enqueue(item) => match queue::enqueue(self.tx, item, limits, self.now)? {
                Admission::Queued(_) => Ok(Settlement::Complete),
                Admission::Duplicate | Admission::Full => Err(Error::Stale),
            },
        }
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

    fn hint(&self, text: &str, meta: &HintMeta) -> Result<(), Error> {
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
            trace: None,
            hint_meta: self.capture.then(|| meta.clone()),
            user_id: None,
            thought_signature: None,
        })?;
        Ok(())
    }

    fn try_change(
        &self,
        plan: &Mutation,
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

    fn change(&self, plan: &Mutation, round: Option<&Round>) -> Result<(), Error> {
        if let Change::Start(topic) = &plan.change {
            if round.is_some() {
                return Err(Error::Stale);
            }
            self.start(topic)?;
            return self.register(plan.participation);
        }
        if round.is_some() || plan.participation == Participation::UpdateNickname {
            self.register(plan.participation)?;
        }
        match &plan.change {
            Change::None => {
                if self.capture
                    && let Some(failure) = &plan.failed_property
                {
                    failure.save(self.tx, self.now)?;
                }
            }
            Change::Start(_) => (),
            Change::Clear => clear(self.tx, &self.id)?,
            Change::Ballot(vote) => self.ballot(vote)?,
            Change::Surrender => self.finish(round.ok_or(Error::Stale)?, false)?,
            Change::ForceEnd => {
                self.finish(round.ok_or(Error::Stale)?, false)?;
                queue::cancel_pending(self.tx, &self.id, self.now, self.retention)?;
            }
            Change::Guess { text, result } => {
                self.guess(round.ok_or(Error::Stale)?, text, result)?;
            }
            Change::Hint { text, meta } => {
                self.hint(text, meta)?;
            }
            Change::Question(answer) => {
                let count = round.ok_or(Error::Stale)?.questions.len();
                self.record(&HistoryItem {
                    question_number: i64::try_from(count + 1).map_err(|_| Error::InvalidData)?,
                    question: answer.question.clone(),
                    answer: answer.answer.text().to_owned(),
                    is_chain: answer.chain,
                    trace: if self.capture {
                        answer.trace.clone()
                    } else {
                        None
                    },
                    hint_meta: None,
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
    pub session: Session,
    pub plan: Plan,
}

type Admissions = Option<Vec<workercontract::AdmissionResult>>;

#[derive(Clone, Copy, Default)]
struct Capture {
    enabled: bool,
    until: Option<i64>,
}

impl Capture {
    fn active(self, now: i64) -> bool {
        self.enabled && self.until.is_none_or(|end| now < end)
    }
}

struct Prepared {
    capture: Capture,
    claim: Claim,
    turn: Turn,
    session: Session,
    mutation: Mutation,
    next: FollowUp<Submission>,
    replies: Vec<outbox::Staged>,
    limits: QueueLimits,
    retention: Duration,
    timeout: Duration,
}

fn aborts_batch(tx: &Transaction<'_>, error: &Error) -> bool {
    tx.is_autocommit()
        || error.is_contention()
        || matches!(error, Error::Sql(source)
            if source.sqlite_error_code() == Some(sqlitedb::rusqlite::ErrorCode::OperationInterrupted))
}

impl Operation for Prepared {
    type Output = Admissions;

    fn write_deadline(&self, cutoff: tokio::time::Instant) -> tokio::time::Instant {
        cutoff.min(tokio::time::Instant::now() + self.timeout)
    }

    fn apply(&self, tx: &Transaction<'_>, clock: &Clock) -> Result<Applied<Admissions>, Error> {
        tx.execute_batch(include_str!("queries/game_savepoint.sql"))?;
        match self.settle(tx, clock) {
            Ok(result) => {
                tx.execute_batch(include_str!("queries/game_release.sql"))?;
                Ok(Applied::Pending(result))
            }
            Err(error) if aborts_batch(tx, &error) => Err(error),
            Err(Error::Identity) => self.revert_conflict(tx, clock, Conflict::Identity),
            Err(Error::CompletionConflict) => self.revert_conflict(tx, clock, Conflict::Payload),
            Err(error) if error.is_row_constraint() => {
                self.revert_conflict(tx, clock, Conflict::Payload)
            }
            Err(error) => {
                tx.execute_batch(include_str!("queries/game_rollback.sql"))?;
                Ok(Applied::RolledBack(error))
            }
        }
    }
}

impl Prepared {
    fn revert_conflict(
        &self,
        tx: &Transaction<'_>,
        clock: &Clock,
        reason: Conflict,
    ) -> Result<Applied<Admissions>, Error> {
        tx.execute_batch(include_str!("queries/game_revert.sql"))?;
        match self.claim.conflict(
            tx,
            clock,
            Review {
                reason,
                retention: self.retention,
            },
        ) {
            Ok(()) => {
                tx.execute_batch(include_str!("queries/game_release.sql"))?;
                Ok(Applied::Pending(None))
            }
            Err(conflict) if aborts_batch(tx, &conflict) => Err(conflict),
            Err(conflict) => {
                tx.execute_batch(include_str!("queries/game_rollback.sql"))?;
                Ok(Applied::RolledBack(conflict))
            }
        }
    }
    fn settle(&self, tx: &Transaction<'_>, clock: &Clock) -> Result<Admissions, Error> {
        let Self {
            claim,
            turn,
            session,
            mutation,
            ..
        } = self;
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
            received_at: claim.received_at(tx)?,
            capture: self.capture.active(now),
            expires: deadline(now, SESSION_TTL)?,
            retention: self.retention,
        };
        apply.verify(session, &mutation.change)?;
        if apply.try_change(mutation, session.round(), claim.pending_id())?
            == CommitOutcome::Conflict
        {
            claim.conflict(
                tx,
                clock,
                Review {
                    reason: Conflict::Payload,
                    retention: self.retention,
                },
            )?;
            return Ok(None);
        }
        let action = apply.queue(&self.next, self.limits)?;
        let admitted = outbox::stage(tx, turn, &self.replies, now)?;
        claim.settle(tx, clock, action)?;
        Ok(Some(admitted))
    }
}

pub struct GameWriter {
    capture: Capture,
    store: Arc<Store>,
    jobs: Arc<WriteBatch<Prepared>>,
}

impl GameWriter {
    pub(crate) fn new(store: &Arc<Store>) -> Self {
        Self {
            capture: Capture::default(),
            store: Arc::clone(store),
            jobs: WriteBatch::new(store, sqlitedb::Priority::High),
        }
    }

    pub(crate) const fn with_capture(mut self, enabled: bool, until: Option<i64>) -> Self {
        self.capture = Capture { enabled, until };
        self
    }

    pub(crate) fn captures_replays(&self) -> Result<bool, Error> {
        Ok(self.capture.enabled && self.capture.active(self.store.now()?))
    }

    pub(crate) async fn commit(
        &self,
        game: GameCommit,
        limits: QueueLimits,
        policy: FailurePolicy,
    ) -> Result<CommitOutcome, Error> {
        let GameCommit {
            claim,
            turn,
            session,
            plan,
        } = game;
        let replies = outbox::prepare(&turn, &plan.replies)?;
        let next = match plan.follow_up {
            FollowUp::Finish => FollowUp::Finish,
            FollowUp::Continue => FollowUp::Continue,
            FollowUp::Enqueue(questions) => FollowUp::Enqueue(Submission::chain(&turn, questions)?),
        };
        let queued = !matches!(next, FollowUp::Finish);
        let cutoff = tokio::time::Instant::now()
            .checked_add(policy.timeout.saturating_mul(2))
            .ok_or(Error::Time)?;
        let request = Prepared {
            capture: self.capture,
            timeout: policy.timeout,
            claim,
            turn,
            session,
            mutation: plan.mutation,
            next,
            replies,
            limits,
            retention: policy.dead_retention,
        };
        let admitted = self
            .jobs
            .insert(request, cutoff)
            .await
            .map_err(|err| Arc::try_unwrap(err).unwrap_or_else(Error::Shared))?;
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
