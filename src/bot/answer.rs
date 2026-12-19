use super::{Action, Bot, Error};
use crate::command::Question;
use crate::decisions::{FailedJudgment, Outcome as Screened, PropertyTrace};
use crate::game::judgment::Resolved;
use crate::game::round::{Change, Guess, Next, QuestionRecord, Round};
use crate::game::{Outcome, Verdict};
use crate::messages::{fixed, render};
use crate::turn::{Lane, Plan, Reply, Turn};

fn classify<'a>(
    question: Question<'a>,
    round: &Round,
    followups: &[String],
    known: impl Fn(&str) -> bool + Copy,
) -> Option<(&'a str, Next<'a>)> {
    let first = round.classify(question, known)?;
    for text in followups {
        round.checked_body(Question::raw(text), known)?;
    }
    Some(first)
}

fn rejection(
    question: Question<'_>,
    round: &Round,
    body: &str,
    followups: &[String],
) -> Option<Plan> {
    if matches!(question, Question::Property(_))
        && round.questions.len() >= crate::game::round::MAX_QUESTIONS
    {
        return Some(Plan::reply(fixed("error.round_limit")));
    }
    (crate::guard::blocks(body) || followups.iter().any(|q| crate::guard::blocks(q)))
        .then(|| Plan::reply(fixed("error.ai_safety_block")))
}

struct PropertyTurn<'a> {
    round: &'a Round,
    turn: &'a Turn,
    text: &'a str,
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
        let mut plan = Plan::new(Change::Question(item), Vec::new());
        finish(&mut plan, self.round, self.turn);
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
        question: Question<'_>,
    ) -> Result<Plan, Error> {
        let Action { claim, turn } = action;
        let followups = turn.initial_followups();
        let Some((body, next)) = classify(question, round, followups, |word| {
            self.catalog.canonical_name(word).is_some()
        }) else {
            return Ok(Plan::reply(fixed("error.question_length")));
        };
        if let Some(reply) = rejection(question, round, body, followups) {
            return Ok(reply);
        }
        let mut plan = match next {
            Next::Duplicate => {
                return Ok(Plan::reply(fixed(
                    "error.invalid_question.duplicate_question",
                )));
            }
            Next::RateLimited(seconds) => {
                let mut plan = rate_limited(seconds);
                if !followups.is_empty() {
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
                    capture: self.writer.captures_replays()?,
                };
                return self.answer_property(claim, property).await;
            }
        };
        finish(&mut plan, round, turn);
        Ok(plan)
    }
}

fn finish(plan: &mut Plan, round: &Round, turn: &Turn) {
    let outcome = match &plan.mutation.change {
        Change::Question(item) => Outcome::Answer(item.answer),
        Change::Guess { result, .. } if !plan.mutation.change.completed() => {
            Outcome::Guess(result.verdict())
        }
        _ => return,
    };
    let skipped = turn.resume_stored_questions(plan, outcome);
    if let Change::Question(item) = &plan.mutation.change {
        plan.replies
            .insert(0, round.status_reply(Some(item), skipped));
    } else if let Some(text) = skipped
        && let Some(Reply::Text(first)) = plan.replies.first_mut()
    {
        first.push_str("\n\n");
        first.push_str(&text);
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

fn guess(turn: &Turn, round: &Round, text: &str, result: Guess) -> Plan {
    let verdict = result.verdict();
    let reply = match verdict {
        Verdict::Accept => round.success(),
        Verdict::Close => fixed("answer.close_call"),
        Verdict::Reject => render(
            "answer.wrong_guess",
            &[("nickname", turn.display_name()), ("guess", text)],
        ),
    };
    Plan::new(
        Change::Guess {
            text: text.into(),
            result,
        },
        vec![Reply::Text(reply)],
    )
}
