use std::sync::Arc;
use std::time::Duration;

use envutil::Env;
use tokio::time::{Instant, MissedTickBehavior};
use workercontract::AttemptOutcome;

use crate::access::{Access, Denial};
use crate::command::{Admin, Command, Participation, TopicRequest};
use crate::decisions::{self, Decisions};
use crate::game::judgment::Resolved;
use crate::game::round::{Change, Round, VoteResult};
use crate::message_templates::{Messages, Rendered};
use crate::messages::help;
use crate::store::{self, Claim, Failure, FailurePolicy, GameCommit, Incoming, QueueLimits, Store};
use crate::topics::{self, Catalog};
use crate::turn::{Plan, Reply, Session, Turn};
use crate::vertex::{self, Vertex};
use templates_sqlite::Snapshot;

mod answer;

pub struct Models {
    pub decisions: Decisions,
    pub vertex: Vertex,
}

#[derive(Clone, Copy)]
struct Action<'a> {
    claim: &'a Claim,
    turn: &'a Turn,
    messages: &'a Messages<'a>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("render game message: {0}")]
    Template(#[from] templates::Error),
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
    #[error("TWENTYQ_REPLAY_CAPTURE_UNTIL must be an RFC 3339 timestamp")]
    CaptureDeadline,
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

    pub(crate) const fn failure_policy(self) -> FailurePolicy {
        FailurePolicy {
            timeout: self.settlement,
            dead_retention: self.dead_retention,
        }
    }

    const fn ineligible(self, claim: &Claim) -> Option<Failure> {
        if claim.model_started() {
            Some(Failure::CallbackTimeout)
        } else if claim.exhausted(self.max_attempts.get()) {
            Some(Failure::Exhausted)
        } else {
            None
        }
    }

    fn retry_or_exhaust(self, attempt: u32) -> Failure {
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
    messages: Option<Arc<Snapshot>>,
    writer: store::GameWriter,
    store: Arc<Store>,
    prefix: String,
    access: Access,
    catalog: Catalog,
    decisions: Decisions,
    vertex: Vertex,
    queue: QueueLimits,
}

fn capture_deadline(env: &Env) -> Result<Option<i64>, Error> {
    let Some(value) = env.get("TWENTYQ_REPLAY_CAPTURE_UNTIL") else {
        return Ok(None);
    };
    let deadline =
        time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
            .map_err(|_| Error::CaptureDeadline)?;
    let millis = deadline.unix_timestamp_nanos().div_euclid(1_000_000);
    Ok(Some(
        i64::try_from(millis).map_err(|_| Error::CaptureDeadline)?,
    ))
}

impl Bot {
    pub fn new(
        store: Arc<Store>,
        env: &Env,
        models: Models,
        queue: QueueLimits,
    ) -> Result<Self, Error> {
        let prefix = crate::command::configured_prefix(env)?;
        if prefix.trim().is_empty()
            || queue.ttl.as_millis() == 0
            || env.bool("TWENTYQ_DECISION_REVIEW_ENABLED")? == Some(false)
        {
            return Err(Error::Settings);
        }
        Ok(Self {
            messages: None,
            writer: store::GameWriter::new(&store).with_capture(
                env.bool("TWENTYQ_REPLAY_CAPTURE")?.unwrap_or(false),
                capture_deadline(env)?,
            ),
            store,
            prefix,
            access: Access::from_env(env)?,
            catalog: Catalog::load()?,
            decisions: models.decisions,
            vertex: models.vertex,
            queue,
        })
    }

    pub(crate) fn with_templates(mut self, snapshot: Arc<Snapshot>) -> Self {
        self.messages = Some(snapshot);
        self
    }

    pub(crate) fn messages(&self, room: &str) -> Messages<'_> {
        match &self.messages {
            Some(snapshot) => Messages::published(snapshot, room),
            None => Messages::embedded(room),
        }
    }

    #[cfg(test)]
    pub(crate) fn pin_replay_topic(
        &mut self,
        category: crate::category::Category,
        reference: Option<&str>,
        limits: Vec<(f64, f64)>,
    ) -> String {
        self.decisions.replay_limits = limits;
        self.catalog.pin_replay_topic(category, reference)
    }

    pub(crate) fn canonical_topic(&self, name: &str) -> Option<&str> {
        self.catalog.canonical_name(name)
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    #[cfg(test)]
    pub(crate) async fn inbox_once(&self, budget: Budget) -> Result<Progress, Error> {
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
        let denial = self.access.denial(&turn, &command);
        let priority = matches!(command, Command::Admin(_)) && denial.is_none();
        if !priority && self.store.defer_behind_pending(&claim, &turn).await? {
            return Ok(Progress::Deferred);
        }
        let messages = self.messages(turn.scope.room());
        let action = Action {
            messages: &messages,
            claim: &claim,
            turn: &turn,
        };
        let prepared = match denial {
            Some(reason) => denied(&messages, &turn, reason)
                .map(|plan| (Session::Independent, plan))
                .map_err(Error::Template),
            None => self.prepare_with_lease(action, &command, budget).await,
        };
        let (session, plan) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => return self.preparation_failed(claim, error, budget).await,
        };
        let game = GameCommit {
            claim,
            turn,
            session,
            plan,
        };
        let result = self
            .writer
            .commit(game, self.queue, budget.failure_policy())
            .await?;
        Ok(match result {
            store::CommitOutcome::Applied => Progress::Completed,
            store::CommitOutcome::Conflict => Progress::Quarantined,
        })
    }

    async fn preparation_failed(
        &self,
        claim: Claim,
        error: Error,
        budget: Budget,
    ) -> Result<Progress, Error> {
        let policy = budget.failure_policy();
        let failure = match error {
            Error::Template(_)
            | Error::State(store::Error::CompletionConflict | store::Error::InvalidData) => {
                self.store.quarantine_conflict(claim, policy).await?;
                return Ok(Progress::Quarantined);
            }
            Error::State(store::Error::Identity) => {
                self.store
                    .fail(claim, Failure::InconsistentIdentity, policy)
                    .await?;
                return Ok(Progress::Quarantined);
            }
            Error::Timeout => budget.retry_or_exhaust(claim.attempts()),
            Error::State(ref source) if source.is_contention() => {
                budget.retry_or_exhaust(claim.attempts())
            }
            Error::State(_)
            | Error::Decisions(_)
            | Error::Generation(_)
            | Error::Topics(_)
            | Error::Config(_)
            | Error::CaptureDeadline
            | Error::Settings => return Err(error),
        };
        self.store.fail(claim, failure, policy).await?;
        Err(error)
    }

    async fn ignore(&self, claim: Claim, reason: Option<&'static str>) -> Result<Progress, Error> {
        self.store.ignore(claim, reason).await?;
        Ok(Progress::Completed)
    }

    async fn keep_lease(&self, claim: &Claim, budget: Budget, end: Instant) -> Error {
        let interval = budget.lease / 3;
        let mut renewal = tokio::time::interval_at(Instant::now() + interval, interval);
        renewal.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            renewal.tick().await;
            if let Err(error) = self.renew_lease(claim, budget, end).await
                && !self.store.record_contention(&error)
            {
                return error.into();
            }
        }
    }

    async fn renew_lease(
        &self,
        claim: &Claim,
        budget: Budget,
        end: Instant,
    ) -> Result<(), store::Error> {
        let renew = || {
            let by = end.min(Instant::now() + budget.settlement);
            self.store.renew_until(claim, budget.lease, Some(by))
        };
        match renew().await {
            Err(error) if error.is_contention() => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                renew().await
            }
            result => result,
        }
    }

    async fn prepare_with_lease(
        &self,
        action: Action<'_>,
        command: &Command<'_>,
        budget: Budget,
    ) -> Result<(Session, Plan), Error> {
        let end = Instant::now() + budget.attempt;
        tokio::select! {
            biased;
            () = tokio::time::sleep_until(end) => Err(Error::Timeout),
            error = self.keep_lease(action.claim, budget, end) => Err(error),
            result = self.prepare(action, command) => result,
        }
    }

    async fn prepare(
        &self,
        action: Action<'_>,
        command: &Command<'_>,
    ) -> Result<(Session, Plan), Error> {
        let messages = action.messages;
        let turn = action.turn;
        let session = self.session(turn, command).await?;
        let round = session.round();
        if command.requires_session() && round.is_none() {
            return Ok((
                session,
                Plan::reply(self.with_prefix(messages, "error.no_session")?),
            ));
        }
        let action = self.dispatch_with_waiting(action, command, round).await;
        let mut plan = Self::response_plan(messages, action, command)?;
        plan.mutation.participation = match (&plan.mutation.change, command.participation()) {
            (Change::None, Participation::Register) => Participation::UpdateNickname,
            (_, participation) => participation,
        };
        if matches!(turn.lane, crate::turn::Lane::Chain { .. })
            && matches!(plan.mutation.change, Change::None)
            && let Some(active) = round
        {
            plan.replies.extend(messages.round(active).status(None)?);
        }
        Ok((session, plan))
    }

    async fn session(&self, turn: &Turn, command: &Command<'_>) -> Result<Session, Error> {
        if !command.reads_round() {
            return Ok(Session::Independent);
        }
        let id = turn.scope.id();
        let user = turn.user_id.clone();
        let loaded = match command {
            Command::Hint | Command::Ask(_) => self.store.round(id, user).await,
            _ => self.store.round_state(id, user).await,
        };
        match loaded {
            Err(store::Error::InvalidData) => Err(store::Error::CompletionConflict.into()),
            result => Ok(Session::observed(result?)),
        }
    }

    fn response_plan(
        messages: &Messages<'_>,
        action: Result<Plan, Error>,
        command: &Command<'_>,
    ) -> Result<Plan, Error> {
        Ok(match action {
            Ok(plan) => plan,
            Err(Error::Decisions(error)) => Self::decision_error(messages, &error),
            Err(Error::State(store::Error::InvalidData))
                if matches!(command, Command::UserStats(_)) =>
            {
                Plan::reply(messages.fixed("error.generic_error"))
            }
            Err(Error::Generation(error)) => Self::generation_error(messages, &error),
            Err(error) => return Err(error),
        })
    }

    fn decision_error(messages: &Messages<'_>, error: &decisions::Error) -> Plan {
        Plan::reply(messages.fixed(match error {
            decisions::Error::Blocked => "error.ai_safety_block",
            decisions::Error::InvalidInput => "error.invalid_question.default",
            decisions::Error::Timeout => "error.ai_timeout",
            _ => "error.generic_error",
        }))
    }

    fn generation_error(messages: &Messages<'_>, error: &vertex::Error) -> Plan {
        Plan::reply(messages.fixed(match error {
            vertex::Error::Timeout => "error.ai_timeout",
            _ => "error.generic_error",
        }))
    }

    fn with_prefix(&self, messages: &Messages<'_>, key: &str) -> Rendered {
        messages.render(key, &[("prefix", &self.prefix)])
    }

    async fn dispatch_with_waiting(
        &self,
        action: Action<'_>,
        command: &Command<'_>,
        round: Option<&Round>,
    ) -> Result<Plan, Error> {
        let waiting = |key| {
            self.store
                .waiting(action.claim, action.turn, action.messages.waiting(key))
        };
        match command {
            Command::Start(_) if round.is_none() => waiting("start.waiting").await?,
            Command::Hint if round.is_some_and(|game| game.hints.is_empty()) => {
                waiting("hint.waiting").await?;
            }
            Command::Ask(_)
                if action.claim.pending_id().is_none()
                    && action.turn.initial_followups().is_empty() =>
            {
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
        let notice = self.store.waiting(
            action.claim,
            action.turn,
            action.messages.waiting("processing.waiting"),
        );
        if let Err(error) = notice.await
            && !self.store.record_contention(&error)
        {
            return Err(error.into());
        }
        work.await
    }

    async fn dispatch(
        &self,
        action: Action<'_>,
        command: &Command<'_>,
        round: Option<&Round>,
    ) -> Result<Plan, Error> {
        let Action {
            claim,
            turn,
            messages,
        } = action;
        let active = || round.ok_or(store::Error::Stale);
        Ok(match command {
            Command::Help => Plan::new(Change::None, vec![help(&self.prefix)]),
            Command::Start(categories) => self.start(action, round, categories).await?,
            Command::Status => Plan::new(Change::None, messages.round(active()?).status(None)?),
            Command::Hint => self.hint(messages, claim, active()?).await?,
            Command::Ask(question) => self.answer(action, active()?, *question).await?,
            Command::Agree => self.vote(messages, active()?, active()?.approve(&turn.user_id))?,
            Command::Surrender => self.vote(
                messages,
                active()?,
                active()?.propose(&turn.user_id, self.store.now()?),
            )?,
            Command::Reject => Plan::reply(messages.fixed("vote.reject_not_supported")),
            Command::Unknown => Plan::reply(messages.fixed("error.unknown_command")),
            Command::SingleQuestionOnly(_) => {
                Plan::reply(self.with_prefix(messages, "error.single_question")?)
            }
            Command::TooManyQuestions => Plan::reply(messages.fixed("error.chain_limit")),
            Command::Admin(command) => admin_plan(messages, *command, round)?,
            Command::RoomStats(period) => Plan::reply(
                messages.room(self.store.room_stats(turn.scope.room(), *period).await?)?,
            ),
            Command::UserStats(target) => {
                Plan::reply(messages.player(self.store.user_stats(turn, *target).await?)?)
            }
            Command::Model => Plan::reply(self.model_info(messages)?),
        })
    }

    async fn start(
        &self,
        action: Action<'_>,
        round: Option<&Round>,
        categories: &[&str],
    ) -> Result<Plan, Error> {
        let Action {
            claim,
            turn,
            messages,
        } = action;
        if let Some(game) = round {
            return Ok(Plan::reply(messages.round(game).resume()?));
        }
        let (request, group) = topics::selection(categories);
        let banned = self.store.recent(turn.scope.id(), request).await?;
        let topic = if let Some(topic) = self.catalog.select_group(request, group, &banned) {
            topic.clone()
        } else if group.is_some() {
            return Err(vertex::Error::Exhausted.into());
        } else {
            self.store.begin_model(claim).await?;
            self.vertex.select(request, banned).await?
        };
        let title = messages.topic_title(&topic)?;
        let category = messages.render("start.category_prefix", &[("category", &title)])?;
        let mut message = if request == TopicRequest::Unknown {
            messages.fixed("start.invalid_category_warning")
        } else {
            String::new()
        };
        message
            .push_str(&messages.render("start.ready_with_category", &[("category", &category)])?);
        Ok(Plan::new(Change::Start(topic), vec![Reply::Text(message)]))
    }

    async fn hint(
        &self,
        messages: &Messages<'_>,
        claim: &Claim,
        round: &Round,
    ) -> Result<Plan, Error> {
        if !round.hints.is_empty() {
            return Ok(Plan::reply(messages.render(
                "error.hint_limit_exceeded",
                &[
                    ("hintCount", &round.hints.len().to_string()),
                    ("maxHints", "1"),
                    ("remaining", "0"),
                ],
            )?));
        }
        self.store.begin_model(claim).await?;
        let plan = self.vertex.hint_questions(round).await?;
        self.store.check_review_lease(claim).await?;
        let screened = match self
            .decisions
            .screen_hint(&round.topic, &plan.questions, &round.recent())
            .await
        {
            Err(decisions::Error::Blocked | decisions::Error::InvalidInput) => {
                return Ok(Plan::reply(messages.fixed("error.generic_error")));
            }
            screened => screened?,
        };
        let hint = match screened {
            decisions::HintOutcome::Judged(judged) => render_hint_choices(&judged, plan.narrowed),
            decisions::HintOutcome::Review {
                question,
                evidence,
                input,
            } => {
                self.store.check_review_lease(claim).await?;
                let Resolved::Judged(answer) = self
                    .vertex
                    .review_property(evidence, round.topic.category, &input)
                    .await?
                else {
                    return Ok(Plan::reply(messages.fixed("error.generic_error")));
                };
                format_hint_pair(&question, answer)
            }
            decisions::HintOutcome::Declined => {
                return Ok(Plan::reply(messages.fixed("error.generic_error")));
            }
        };
        let message =
            messages.render("hint.generated", &[("hintNumber", "1"), ("content", &hint)])?;
        Ok(Plan::new(Change::Hint(hint), vec![Reply::Text(message)]))
    }

    fn vote(&self, messages: &Messages<'_>, round: &Round, result: VoteResult) -> Rendered<Plan> {
        let refresh = matches!(result, VoteResult::Refresh(_));
        let (key, vote) = match result {
            VoteResult::Finish => {
                return Ok(Plan::new(
                    Change::Surrender,
                    vec![Reply::Text(messages.round(round).surrender()?)],
                ));
            }
            VoteResult::Missing => {
                return self
                    .with_prefix(messages, "vote.not_found")
                    .map(Plan::reply);
            }
            VoteResult::AlreadyVoted => {
                return Ok(Plan::reply(messages.fixed("vote.already_voted")));
            }
            VoteResult::Ineligible => return Ok(Plan::reply(messages.fixed("vote.cannot_vote"))),
            VoteResult::Open(vote) => ("vote.start", vote),
            VoteResult::Progress(vote) => ("vote.agree_progress", vote),
            VoteResult::Refresh(vote) => ("vote.in_progress", vote),
        };
        let required = vote.required();
        let current = vote.approvals.len();
        let text = messages.render(
            key,
            &[
                ("prefix", &self.prefix),
                ("required", &required.to_string()),
                ("current", &current.to_string()),
                ("remain", &required.saturating_sub(current).to_string()),
            ],
        )?;
        Ok(if refresh {
            Plan::reply(text)
        } else {
            Plan::new(Change::Ballot(vote), vec![Reply::Text(text)])
        })
    }

    fn model_info(&self, messages: &Messages<'_>) -> Rendered {
        Ok([
            messages.fixed("model_info.header"),
            messages.render("model_info.default", &[("model", self.vertex.model())])?,
            messages.render("model_info.hints", &[("model", self.vertex.model())])?,
            messages.render("model_info.answer", &[("model", decisions::MODEL)])?,
            messages.render("model_info.verify", &[("model", decisions::MODEL)])?,
            messages.render("model_info.max_retries", &[("value", "0")])?,
            messages.render("model_info.transport", &[("mode", self.vertex.transport())])?,
        ]
        .join("\n"))
    }
}

fn denied(messages: &Messages<'_>, turn: &Turn, reason: Denial) -> Rendered<Plan> {
    Ok(match reason {
        Denial::Ignore => Plan::new(Change::None, Vec::new()),
        Denial::NotAdmin => Plan::reply(messages.fixed("error.no_permission")),
        Denial::BlockedUser => Plan::reply(messages.render(
            "error.user_blocked",
            &[("nickname", &turn.display_name(messages))],
        )?),
        Denial::BlockedRoom => Plan::reply(messages.fixed("error.chat_blocked")),
    })
}

fn admin_plan(messages: &Messages<'_>, command: Admin, round: Option<&Round>) -> Rendered<Plan> {
    Ok(match command {
        Admin::ClearAll => Plan::new(
            Change::Clear,
            vec![Reply::Text(messages.fixed("admin.clear_all_success"))],
        ),
        Admin::ForceEnd => match round {
            None => Plan::reply(messages.fixed("error.no_session_short")),
            Some(game) => Plan::new(
                Change::ForceEnd,
                vec![Reply::Text(format!(
                    "{}{}",
                    messages.fixed("admin.force_end_prefix"),
                    messages.round(game).surrender()?
                ))],
            ),
        },
    })
}

const fn is_positive_hint(scale: crate::game::Scale) -> bool {
    matches!(
        scale,
        crate::game::Scale::Yes | crate::game::Scale::UsuallyYes
    )
}

fn format_hint_pair(question: &str, answer: crate::game::Scale) -> String {
    format!("{question} → {}", answer.text())
}

fn select_second_hint(
    first: crate::game::Scale,
    rest: &[(String, crate::game::Scale)],
) -> &(String, crate::game::Scale) {
    let (preferred, fallback) = if is_positive_hint(first) {
        (crate::game::Scale::No, crate::game::Scale::UsuallyNo)
    } else {
        (crate::game::Scale::Yes, crate::game::Scale::UsuallyYes)
    };
    rest.iter()
        .find(|(_, scale)| *scale == preferred)
        .or_else(|| rest.iter().find(|(_, scale)| *scale == fallback))
        .unwrap_or(&rest[0])
}

pub(crate) fn render_hint_choices(
    judged: &[(String, crate::game::Scale)],
    narrowed: bool,
) -> String {
    let (first_q, first_a) = &judged[0];
    if narrowed || judged.len() == 1 {
        return format_hint_pair(first_q, *first_a);
    }
    let (second_q, second_a) = select_second_hint(*first_a, &judged[1..]);
    if !is_positive_hint(*first_a) && is_positive_hint(*second_a) {
        format!(
            "{} · {}",
            format_hint_pair(second_q, *second_a),
            format_hint_pair(first_q, *first_a)
        )
    } else {
        format!(
            "{} · {}",
            format_hint_pair(first_q, *first_a),
            format_hint_pair(second_q, *second_a)
        )
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;

    #[test]
    fn capture_deadline_requires_an_absolute_time() {
        assert_eq!(capture_deadline(&Env::default()).unwrap(), None);
        let configured =
            |raw| capture_deadline(&Env::from_pairs([("TWENTYQ_REPLAY_CAPTURE_UNTIL", raw)]));
        assert_eq!(
            configured("2027-01-15T17:00:01+09:00").unwrap(),
            Some(1_800_000_001_000)
        );
        for invalid in ["2027-01-15", "2027-01-15T08:00:01", "7d", "false"] {
            std::assert_matches!(configured(invalid), Err(Error::CaptureDeadline));
        }
    }
}
