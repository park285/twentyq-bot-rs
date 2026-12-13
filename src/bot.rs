use std::sync::Arc;
use std::time::Duration;

use envutil::Env;
use tokio::time::{Instant, MissedTickBehavior};
use workercontract::AttemptOutcome;

use crate::access::Access;
use crate::command::{Admin, Command, Participation, TopicRequest};
use crate::decisions::{self, Decisions};
use crate::game::round::{Change, Round, VoteResult};
use crate::messages::{fixed, help, render};
use crate::store::{self, Claim, Failure, FailurePolicy, GameCommit, Incoming, QueueLimits, Store};
use crate::topics::{self, Catalog};
use crate::turn::{Plan, Reply, Turn};
use crate::vertex::{self, Vertex};

mod answer;
use answer::Prompt;

pub struct Models {
    pub decisions: Decisions,
    pub vertex: Vertex,
}

#[derive(Clone, Copy)]
struct Action<'a> {
    claim: &'a Claim,
    turn: &'a Turn,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    State(#[from] store::Error),
    #[error(transparent)]
    Decisions(#[from] decisions::Error),
    #[error(transparent)]
    Generation(#[from] vertex::Error),
    #[error(transparent)]
    Topics(#[from] topics::CatalogError),
    #[error(transparent)]
    Config(#[from] envutil::Error),
    #[error("invalid worker budget or command prefix")]
    Settings,
    #[error("game preparation timed out")]
    Timeout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Idle,
    Deferred,
    Completed,
    Quarantined,
}

#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub lease: Duration,
    pub settlement: Duration,
    pub dead_retention: Duration,
    pub attempt: Duration,
    pub max_attempts: std::num::NonZeroU32,
    pub retry_base: Duration,
    pub retry_max: Duration,
}

impl Budget {
    pub(crate) fn validate(self) -> Result<(), Error> {
        if self.lease.as_millis() < 3
            || self.attempt.is_zero()
            || self.settlement.as_millis() == 0
            || self.settlement.saturating_mul(3) >= self.lease
            || self.dead_retention.as_millis() == 0
            || self.retry_base.as_millis() == 0
            || self.retry_base > self.retry_max
            || Instant::now().checked_add(self.attempt).is_none()
            || Instant::now().checked_add(self.lease).is_none()
        {
            return Err(Error::Settings);
        }
        Ok(())
    }

    const fn failure_policy(self) -> FailurePolicy {
        FailurePolicy {
            timeout: self.settlement,
            dead_retention: self.dead_retention,
        }
    }

    const fn ineligible(self, claim: &Claim) -> Option<Failure> {
        if claim.model_started() {
            Some(Failure::CallbackTimeout)
        } else if claim.attempts() > self.max_attempts.get() {
            Some(Failure::Exhausted)
        } else {
            None
        }
    }

    fn failed(self, attempt: u32) -> Failure {
        if attempt >= self.max_attempts.get() {
            return Failure::Exhausted;
        }
        let mut delay = self.retry_base;
        for _ in 1..attempt {
            if delay >= self.retry_max {
                break;
            }
            delay = delay.saturating_mul(2);
        }
        Failure::RetryAfter(delay.min(self.retry_max))
    }
}

pub struct Bot {
    writer: store::GameWriter,
    store: Arc<Store>,
    prefix: String,
    access: Access,
    catalog: Catalog,
    decisions: Decisions,
    vertex: Vertex,
    review_enabled: bool,
    queue: QueueLimits,
}

impl Bot {
    pub fn new(
        store: Arc<Store>,
        env: &Env,
        models: Models,
        queue: QueueLimits,
    ) -> Result<Self, Error> {
        let prefix = env.parse_or("TWENTYQ_COMMAND_PREFIX", String::from("/20q"))?;
        let review_enabled = env
            .bool("TWENTYQ_DECISION_REVIEW_ENABLED")?
            .unwrap_or(false);
        if prefix.trim().is_empty()
            || queue.ttl.as_millis() == 0
            || (review_enabled && !models.vertex.supports_review())
        {
            return Err(Error::Settings);
        }
        Ok(Self {
            writer: store::GameWriter::new(&store),
            store,
            prefix,
            access: Access::from_env(env)?,
            catalog: Catalog::load()?,
            decisions: models.decisions,
            vertex: models.vertex,
            review_enabled,
            queue,
        })
    }

    #[cfg(test)]
    pub(crate) fn pin_replay_topic(
        &mut self,
        category: crate::category::Category,
        reference: Option<&str>,
    ) -> String {
        self.catalog.pin_replay_topic(category, reference)
    }

    pub(crate) fn canonical_topic(&self, name: &str) -> Option<&str> {
        self.catalog.canonical_name(name)
    }

    pub(crate) fn has_topic(&self, name: &str) -> bool {
        self.catalog.has_name(name)
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    pub async fn inbox_once(&self, budget: Budget) -> Result<Progress, Error> {
        budget.validate()?;
        let claim = self.store.claim_inbox(budget.lease).await?;
        self.run(claim, budget).await
    }

    pub async fn pending_once(&self, scope: &str, budget: Budget) -> Result<Progress, Error> {
        budget.validate()?;
        let claim = self.store.claim_pending(scope, budget.lease).await?;
        self.run(claim, budget).await
    }

    pub(crate) fn write_metrics(&self, text: &mut String) -> std::fmt::Result {
        self.decisions.write_metrics(text)?;
        self.vertex.write_metrics(text)
    }

    pub(crate) async fn run(&self, job: Option<Claim>, budget: Budget) -> Result<Progress, Error> {
        let Some(claim) = job else {
            return Ok(Progress::Idle);
        };
        let meter = if claim.pending_id().is_some() {
            &self.store.activity.pending
        } else {
            &self.store.activity.inbox
        };
        let _attempt = meter.tracker.begin_attempt(std::time::Instant::now());
        let result = self.process(claim, budget).await;
        let outcome = match &result {
            Ok(Progress::Quarantined) => AttemptOutcome::OutcomeUnknown,
            Err(Error::State(error)) if error.commit_unknown() => AttemptOutcome::OutcomeUnknown,
            Ok(_) => AttemptOutcome::Success,
            Err(Error::Timeout) => AttemptOutcome::Timeout,
            Err(Error::State(error)) if error.is_fenced() => AttemptOutcome::Canceled,
            Err(_) => AttemptOutcome::Failed,
        };
        meter.totals.record_attempt(outcome);
        result
    }

    async fn process(&self, claim: Claim, budget: Budget) -> Result<Progress, Error> {
        if let Some(failure) = budget.ineligible(&claim) {
            self.store
                .fail(claim, failure, budget.failure_policy())
                .await?;
            return Ok(Progress::Quarantined);
        }
        let turn = match claim.decode(&self.prefix) {
            Err(store::Error::Identity | store::Error::InvalidData) => {
                self.store
                    .fail(
                        claim,
                        Failure::InconsistentIdentity,
                        budget.failure_policy(),
                    )
                    .await?;
                return Ok(Progress::Quarantined);
            }
            Err(error) => return Err(error.into()),
            Ok(Incoming::Ignore) => return self.ignore(claim, None).await,
            Ok(Incoming::Discard(reason)) => return self.ignore(claim, Some(reason)).await,
            Ok(Incoming::Command(turn)) => turn,
        };
        self.execute(claim, turn, budget).await
    }

    async fn execute(&self, claim: Claim, turn: Turn, budget: Budget) -> Result<Progress, Error> {
        let Some(command) = turn.command(&self.prefix) else {
            return self.ignore(claim, None).await;
        };
        let priority =
            matches!(command, Command::Admin(_)) && self.access.denial(&turn, &command).is_none();
        if !priority && self.store.defer_behind_pending(&claim, &turn).await? {
            return Ok(Progress::Deferred);
        }
        let action = Action {
            claim: &claim,
            turn: &turn,
        };
        let prepared = self.prepare_with_lease(action, &command, budget).await;
        let (round, plan) = match prepared {
            Ok(prepared) => prepared,
            Err(error @ Error::State(_)) => return Err(error),
            Err(error) => {
                let failure = match &error {
                    Error::Timeout => Failure::CallbackTimeout,
                    _ => budget.failed(claim.attempts()),
                };
                self.store
                    .fail(claim, failure, budget.failure_policy())
                    .await?;
                return Err(error);
            }
        };
        let result = self
            .writer
            .commit(
                GameCommit {
                    claim,
                    turn,
                    round,
                    plan,
                },
                self.queue,
                budget.failure_policy(),
            )
            .await?;
        Ok(match result {
            store::CommitOutcome::Applied => Progress::Completed,
            store::CommitOutcome::Conflict => Progress::Quarantined,
        })
    }

    async fn ignore(&self, claim: Claim, reason: Option<&'static str>) -> Result<Progress, Error> {
        self.store.ignore(claim, reason).await?;
        Ok(Progress::Completed)
    }

    async fn renew_lease(&self, claim: &Claim, lease: Duration) -> Result<(), Error> {
        for attempt in 0..2 {
            match self.store.renew(claim, lease).await {
                Ok(()) => return Ok(()),
                Err(error) if error.is_contention() && attempt == 0 => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(error) if error.is_contention() => return Ok(()),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    async fn prepare_with_lease(
        &self,
        action: Action<'_>,
        command: &Command<'_>,
        budget: Budget,
    ) -> Result<(Option<Round>, Plan), Error> {
        let interval = budget.lease / 3;
        let mut renewal = tokio::time::interval_at(Instant::now() + interval, interval);
        renewal.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let work = tokio::time::timeout(budget.attempt, self.prepare(action, command));
        tokio::pin!(work);
        loop {
            tokio::select! {
                result = &mut work => return result.map_err(|_| Error::Timeout)?,
                _ = renewal.tick() => self.renew_lease(action.claim, budget.lease).await?,
            }
        }
    }

    async fn prepare(
        &self,
        action: Action<'_>,
        command: &Command<'_>,
    ) -> Result<(Option<Round>, Plan), Error> {
        let turn = action.turn;
        let round = self
            .store
            .round(turn.scope.id(), turn.user_id.clone())
            .await?;
        if let Some(denied) = self.access.denial(turn, command) {
            return Ok((round, denied));
        }
        if command.requires_session() && round.is_none() {
            return Ok((None, Plan::reply(self.with_prefix("error.no_session"))));
        }
        let action = self
            .dispatch_with_waiting(action, command, round.as_ref())
            .await;
        let mut plan = Self::response_plan(action, command)?;
        plan.participation = match (&plan.change, command.participation()) {
            (Change::None, Participation::Register) => Participation::UpdateNickname,
            (_, participation) => participation,
        };
        if matches!(turn.lane, crate::turn::Lane::Chain { .. })
            && matches!(plan.change, Change::None)
            && let Some(active) = &round
        {
            plan.replies.extend(active.status(None));
        }
        Ok((round, plan))
    }

    fn response_plan(action: Result<Plan, Error>, command: &Command<'_>) -> Result<Plan, Error> {
        Ok(match action {
            Ok(plan) => plan,
            Err(Error::Decisions(error)) => {
                let key = match error {
                    decisions::Error::Blocked => "error.ai_safety_block",
                    decisions::Error::InvalidInput => "error.invalid_question.default",
                    decisions::Error::Timeout => "error.ai_timeout",
                    _ => "error.generic_error",
                };
                Plan::reply(fixed(key))
            }
            Err(Error::State(store::Error::InvalidData))
                if matches!(command, Command::UserStats(_)) =>
            {
                Plan::reply(fixed("error.generic_error"))
            }
            Err(Error::Generation(error)) => {
                let key = match error {
                    vertex::Error::Timeout => "error.ai_timeout",
                    _ => "error.generic_error",
                };
                Plan::reply(fixed(key))
            }
            Err(error) => return Err(error),
        })
    }

    fn with_prefix(&self, key: &str) -> String {
        render(key, &[("prefix", &self.prefix)])
    }

    async fn dispatch_with_waiting(
        &self,
        action: Action<'_>,
        command: &Command<'_>,
        round: Option<&Round>,
    ) -> Result<Plan, Error> {
        let waiting = |key| self.store.waiting(action.claim, action.turn, fixed(key));
        match command {
            Command::Start(_) if round.is_none() => waiting("start.waiting").await?,
            Command::Hint(_) if round.is_some_and(|game| game.hints.is_empty()) => {
                waiting("hint.waiting").await?;
            }
            Command::Ask(_) if action.claim.pending_id().is_none() => {
                return self.slow_question(action, command, round).await;
            }
            _ => (),
        }
        self.dispatch(action, command, round).await
    }

    async fn slow_question(
        &self,
        action: Action<'_>,
        command: &Command<'_>,
        round: Option<&Round>,
    ) -> Result<Plan, Error> {
        let work = self.dispatch(action, command, round);
        tokio::pin!(work);
        if let Ok(done) = tokio::time::timeout(Duration::from_secs(5), &mut work).await {
            return done;
        }
        self.store
            .waiting(action.claim, action.turn, fixed("processing.waiting"))
            .await?;
        work.await
    }

    async fn dispatch(
        &self,
        action: Action<'_>,
        command: &Command<'_>,
        round: Option<&Round>,
    ) -> Result<Plan, Error> {
        let Action { claim, turn } = action;
        let active = || round.ok_or(store::Error::Stale);
        Ok(match command {
            Command::Help => Plan::new(Change::None, vec![help(&self.prefix)]),
            Command::Start(categories) => self.start(action, round, categories).await?,
            Command::Status => Plan::new(Change::None, active()?.status(None)),
            Command::Hint(_) => self.hint(claim, active()?).await?,
            Command::Ask(question) => {
                self.answer(action, active()?, Prompt::single(*question))
                    .await?
            }
            Command::Chain {
                condition,
                first,
                rest,
            } => {
                self.answer(action, active()?, Prompt::chain(*first, *condition, rest))
                    .await?
            }
            Command::Agree => self.vote(active()?, active()?.approve(&turn.user_id)),
            Command::Surrender => self.vote(
                active()?,
                active()?.propose(&turn.user_id, self.store.now()?),
            ),
            Command::Reject => Plan::reply(fixed("vote.reject_not_supported")),
            Command::Unknown => Plan::reply(fixed("error.unknown_command")),
            Command::TooManyQuestions => Plan::reply(fixed("error.chain_limit")),
            Command::Admin(command) => admin_plan(*command, round),
            Command::RoomStats(period) => {
                Plan::reply(self.store.room_stats(turn.scope.room(), *period).await?)
            }
            Command::UserStats(target) => Plan::reply(self.store.user_stats(turn, *target).await?),
            Command::Model => Plan::reply(self.model_info()),
        })
    }

    async fn start(
        &self,
        action: Action<'_>,
        round: Option<&Round>,
        categories: &[&str],
    ) -> Result<Plan, Error> {
        if let Some(game) = round {
            return Ok(Plan::reply(game.resume()));
        }
        let Action { claim, turn } = action;
        let request = TopicRequest::select(categories);
        let banned = self.store.recent(turn.scope.id(), request).await?;
        let topic = if let Some(topic) = self.catalog.select(request, &banned) {
            topic.clone()
        } else {
            self.store.begin_model(claim).await?;
            self.vertex.select(request, banned).await?
        };
        let category = render(
            "start.category_prefix",
            &[("category", topic.category.label())],
        );
        let mut message = if request == TopicRequest::Unknown {
            fixed("start.invalid_category_warning")
        } else {
            String::new()
        };
        message.push_str(&render(
            "start.ready_with_category",
            &[("category", &category)],
        ));
        Ok(Plan::new(Change::Start(topic), vec![Reply::Text(message)]))
    }

    async fn hint(&self, claim: &Claim, round: &Round) -> Result<Plan, Error> {
        if !round.hints.is_empty() {
            return Ok(Plan::reply(render(
                "error.hint_limit_exceeded",
                &[
                    ("hintCount", &round.hints.len().to_string()),
                    ("maxHints", "1"),
                    ("remaining", "0"),
                ],
            )));
        }
        self.store.begin_model(claim).await?;
        let hint = match self.vertex.hint_once(&round.topic).await {
            Ok(hint) => hint,
            Err(vertex::Error::InvalidOutput) => {
                self.store.check_review_lease(claim).await?;
                self.vertex.hint_once(&round.topic).await?
            }
            Err(error) => return Err(error.into()),
        };
        let message = render("hint.generated", &[("hintNumber", "1"), ("content", &hint)]);
        Ok(Plan::new(Change::Hint(hint), vec![Reply::Text(message)]))
    }

    fn vote(&self, round: &Round, result: VoteResult) -> Plan {
        let refresh = matches!(result, VoteResult::Refresh(_));
        let (key, vote) = match result {
            VoteResult::Finish => {
                return Plan::new(Change::Surrender, vec![Reply::Text(round.surrender())]);
            }
            VoteResult::Missing => return Plan::reply(self.with_prefix("vote.not_found")),
            VoteResult::AlreadyVoted => return Plan::reply(fixed("vote.already_voted")),
            VoteResult::Ineligible => return Plan::reply(fixed("vote.cannot_vote")),
            VoteResult::Open(vote) => ("vote.start", vote),
            VoteResult::Progress(vote) => ("vote.agree_progress", vote),
            VoteResult::Refresh(vote) => ("vote.in_progress", vote),
        };
        let required = vote.required();
        let current = vote.approvals.len();
        let text = render(
            key,
            &[
                ("prefix", &self.prefix),
                ("required", &required.to_string()),
                ("current", &current.to_string()),
                ("remain", &required.saturating_sub(current).to_string()),
            ],
        );
        if refresh {
            Plan::reply(text)
        } else {
            Plan::new(Change::Ballot(vote), vec![Reply::Text(text)])
        }
    }

    fn model_info(&self) -> String {
        [
            fixed("model_info.header"),
            render("model_info.default", &[("model", self.vertex.model())]),
            render("model_info.hints", &[("model", self.vertex.model())]),
            render("model_info.answer", &[("model", decisions::MODEL)]),
            render("model_info.verify", &[("model", decisions::MODEL)]),
            render("model_info.max_retries", &[("value", "0")]),
            render("model_info.transport", &[("mode", self.vertex.transport())]),
        ]
        .join("\n")
    }
}

fn admin_plan(command: Admin, round: Option<&Round>) -> Plan {
    match command {
        Admin::ClearAll => Plan::new(
            Change::Clear,
            vec![Reply::Text(fixed("admin.clear_all_success"))],
        ),
        Admin::ForceEnd => match round {
            None => Plan::reply(fixed("error.no_session_short")),
            Some(game) => Plan::new(
                Change::ForceEnd,
                vec![Reply::Text(format!(
                    "{}{}",
                    fixed("admin.force_end_prefix"),
                    game.surrender()
                ))],
            ),
        },
    }
}
