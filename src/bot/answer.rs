use super::{Action, Bot, Error};
use crate::command::{Condition, Question};
use crate::decisions::{FailedJudgment, Outcome as Screened, PropertyTrace};
use crate::game::judgment::Resolved;
use crate::game::round::{Change, Guess, Next, QuestionRecord, Round};
use crate::game::{Outcome, Verdict};
use crate::messages::{fixed, render};
use crate::turn::{FollowUp, Lane, Plan, Questions, Reply, Turn};

pub(super) struct Prompt<'a> {
    question: Question<'a>,
    chain: Option<Chain<'a>>,
}

struct Chain<'a> {
    condition: Condition,
    rest: &'a [&'a str],
}

impl<'a> Prompt<'a> {
    fn classify(
        &self,
        round: &Round,
        known: impl Fn(&str) -> bool + Copy,
    ) -> Option<(&'a str, Next<'a>)> {
        let first = round.classify(self.question, known)?;
        if let Some(chain) = &self.chain {
            for text in chain.rest {
                round.checked_body(Question::raw(text), known)?;
            }
        }
        Some(first)
    }

    fn rejection(&self, round: &Round, body: &str) -> Option<Plan> {
        if matches!(self.question, Question::Property(_))
            && round.questions.len() >= crate::game::round::MAX_QUESTIONS
        {
            return Some(Plan::reply(fixed("error.round_limit")));
        }
        let rest = self.chain.as_ref().map_or(&[][..], |chain| chain.rest);
        (crate::guard::blocks(body) || rest.iter().any(|q| crate::guard::blocks(q)))
            .then(|| Plan::reply(fixed("error.ai_safety_block")))
    }

    pub(super) const fn single(question: Question<'a>) -> Self {
        Self {
            question,
            chain: None,
        }
    }

    pub(super) const fn chain(
        question: Question<'a>,
        condition: Condition,
        rest: &'a [&'a str],
    ) -> Self {
        Self {
            question,
            chain: Some(Chain { condition, rest }),
        }
    }
}

struct PropertyTurn<'a> {
    round: &'a Round,
    turn: &'a Turn,
    text: &'a str,
    chain: Option<Chain<'a>>,
    capture: bool,
}

impl PropertyTurn<'_> {
    fn failed(&self, mut plan: Plan, evidence: impl FnOnce() -> Option<FailedJudgment>) -> Plan {
        if self.capture
            && let Some(failure) = evidence()
        {
            plan.mutation.failed_property =
                Some(Box::new(crate::store::replay::FailedProperty::new(
                    self.round,
                    self.text,
                    self.turn.lane,
                    failure,
                )));
        }
        plan
    }

    fn complete(
        self,
        result: Resolved<crate::game::Scale>,
        trace: impl FnOnce() -> PropertyTrace,
    ) -> Plan {
        let Resolved::Judged(answer) = result else {
            return decline(&result);
        };
        let item = QuestionRecord {
            question: self.text.to_owned(),
            answer,
            trace: self.capture.then(trace),
            chain: matches!(self.turn.lane, Lane::Chain { .. }),
            user: Some(self.turn.user_id.clone()),
        };
        let replies = self.round.status(Some(&item));
        let mut plan = Plan::new(Change::Question(item), replies);
        finish(&mut plan, self.turn, Outcome::Answer(answer), self.chain);
        plan
    }
}

impl Bot {
    async fn verify_guess(
        &self,
        claim: &crate::store::Claim,
        round: &Round,
        text: &str,
    ) -> Result<Resolved<Guess>, Error> {
        self.store.begin_model(claim).await?;
        let screened = self.decisions.screen_guess(&round.topic, text).await?;
        match screened.outcome {
            Screened::Final(result) => Ok(result.map(Guess::Judged)),
            Screened::Review(evidence, input) => {
                self.store.check_review_lease(claim).await?;
                Ok(self
                    .vertex
                    .review_guess(evidence, &input)
                    .await?
                    .map(Guess::Reviewed))
            }
        }
    }

    async fn answer_property(
        &self,
        claim: &crate::store::Claim,
        property: PropertyTurn<'_>,
    ) -> Result<Plan, Error> {
        self.store.begin_model(claim).await?;
        let round = property.round;
        let screened = match self
            .decisions
            .screen_property(&round.topic, property.text, &round.recent())
            .await
        {
            Ok(screened) => screened,
            Err(error) => {
                return Ok(property.failed(Self::decision_error(&error), || {
                    self.decisions.failed_primary(&error)
                }));
            }
        };
        let (outcome, model) = match &screened.outcome {
            Screened::Final(result) => (Ok(*result), None),
            Screened::Review(evidence, input) => {
                self.store.check_review_lease(claim).await?;
                let result = self
                    .vertex
                    .review_property(*evidence, round.topic.category, input)
                    .await;
                (result, Some(self.vertex.model()))
            }
        };
        Ok(match outcome {
            Ok(result) => property.complete(result, || screened.into_trace(model)),
            Err(error) => property.failed(Self::generation_error(&error), || {
                FailedJudgment::review(&error, screened.into_trace(model))
            }),
        })
    }

    pub(super) async fn answer(
        &self,
        action: Action<'_>,
        round: &Round,
        prompt: Prompt<'_>,
    ) -> Result<Plan, Error> {
        let Action { claim, turn } = action;
        let Some((body, next)) =
            prompt.classify(round, |word| self.catalog.canonical_name(word).is_some())
        else {
            return Ok(Plan::reply(fixed("error.question_length")));
        };
        if let Some(reply) = prompt.rejection(round, body) {
            return Ok(reply);
        }
        let chain = prompt.chain;
        let (mut plan, outcome) = match next {
            Next::Duplicate => {
                return Ok(Plan::reply(fixed(
                    "error.invalid_question.duplicate_question",
                )));
            }
            Next::RateLimited(seconds) => {
                let mut plan = rate_limited(seconds);
                if chain.is_some() {
                    plan.replies.extend(round.status(None));
                }
                return Ok(plan);
            }
            Next::Exact => guess(turn, round, body, Guess::Exact),
            Next::Verify => {
                let result = self.verify_guess(claim, round, body).await?;
                let Resolved::Judged(decision) = result else {
                    return Ok(decline(&result));
                };
                guess(turn, round, body, decision)
            }
            Next::Answer(text) => {
                let property = PropertyTurn {
                    round,
                    turn,
                    text,
                    chain,
                    capture: self.writer.captures_replays()?,
                };
                return self.answer_property(claim, property).await;
            }
        };
        finish(&mut plan, turn, outcome, chain);
        Ok(plan)
    }
}

fn finish(plan: &mut Plan, turn: &Turn, outcome: Outcome, chain: Option<Chain<'_>>) {
    if plan.mutation.change.completed() {
        return;
    }
    if let Some(chain) = chain {
        chain.apply(plan, turn, outcome);
    } else if let Lane::Chain { condition, .. } = turn.lane
        && !turn.chain_rest.is_empty()
    {
        if outcome.continues(condition) {
            plan.follow_up = FollowUp::Continue;
        } else {
            append_skipped(plan, &turn.chain_rest);
        }
    }
}

fn append_skipped<S: AsRef<str>>(plan: &mut Plan, rest: &[S]) {
    let joined = rest
        .iter()
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join(", ");
    let skipped = render("chain.condition_not_met", &[("questions", &joined)]);
    if let Some(Reply::Text(first)) = plan.replies.first_mut() {
        first.push_str("\n\n");
        first.push_str(&skipped);
    }
}

fn rate_limited(seconds: u64) -> Plan {
    Plan::reply(render(
        "error.guess_rate_limit",
        &[
            ("totalSeconds", "30"),
            ("remainingSeconds", &seconds.to_string()),
        ],
    ))
}

fn decline<T>(resolved: &Resolved<T>) -> Plan {
    let key = match resolved {
        Resolved::Invalid => "error.invalid_question.default",
        Resolved::PolicyViolation => "error.ai_safety_block",
        Resolved::ResearchRequired => "error.decision_needs_research",
        Resolved::Judged(_) => unreachable!("judged turns have an outcome"),
    };
    Plan::reply(fixed(key))
}

fn guess(turn: &Turn, round: &Round, text: &str, result: Guess) -> (Plan, Outcome) {
    let verdict = result.verdict();
    let reply = match verdict {
        Verdict::Accept => round.success(),
        Verdict::Close => fixed("answer.close_call"),
        Verdict::Reject => render(
            "answer.wrong_guess",
            &[("nickname", turn.display_name()), ("guess", text)],
        ),
    };
    let plan = Plan::new(
        Change::Guess {
            text: text.into(),
            result,
        },
        vec![Reply::Text(reply)],
    );
    (plan, Outcome::Guess(verdict))
}

impl Chain<'_> {
    fn apply(self, plan: &mut Plan, turn: &Turn, outcome: Outcome) {
        let Self { condition, rest } = self;
        if !outcome.continues(condition) {
            append_skipped(plan, rest);
            return;
        }
        let Some((first, tail)) = rest.split_first() else {
            return;
        };
        let details = rest
            .iter()
            .enumerate()
            .map(|(index, question)| {
                render(
                    "chain.queue_item",
                    &[("index", &(index + 1).to_string()), ("question", question)],
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let notice = render(
            "lock.message_queued",
            &[("user", turn.display_name()), ("queueDetails", &details)],
        );
        plan.follow_up = FollowUp::Enqueue(Questions {
            first: (*first).to_owned(),
            rest: tail.iter().map(|s| (*s).to_owned()).collect(),
            condition,
        });
        plan.replies.push(Reply::Notice(notice));
    }
}
