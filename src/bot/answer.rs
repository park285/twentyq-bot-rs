use super::{Action, Bot, Error};
use crate::category::Category;
use crate::command::Question;
use crate::decisions::{FailedJudgment, Outcome as Screened, PropertyTrace};
use crate::game::judgment::{PropertyEvidence, Resolved};
use crate::game::round::{Change, Guess, Next, QuestionRecord, Round};
use crate::game::{Outcome, Scale, Verdict};
use crate::message_templates::{Messages, Rendered};
use crate::turn::{Lane, Plan, Reply, Turn};

type Reviewed<'a> = (
    Result<Resolved<Scale>, crate::vertex::Error>,
    Option<&'a str>,
);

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
    action: Action<'_>,
    question: Question<'_>,
    round: &Round,
    body: &str,
) -> Option<Plan> {
    let messages = action.messages;
    let followups = action.turn.initial_followups();
    if matches!(question, Question::Property(_))
        && round.questions.len() >= crate::game::round::MAX_QUESTIONS
    {
        return Some(Plan::reply(messages.fixed("error.round_limit")));
    }
    (crate::guard::blocks(body) || followups.iter().any(|q| crate::guard::blocks(q)))
        .then(|| Plan::reply(messages.fixed("error.ai_safety_block")))
}

struct PropertyTurn<'a> {
    messages: &'a Messages<'a>,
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
        result: Resolved<Scale>,
        trace: impl FnOnce() -> PropertyTrace,
    ) -> Rendered<Plan> {
        let Resolved::Judged(answer) = result else {
            return Ok(decline(self.messages, &result));
        };
        let item = QuestionRecord {
            question: self.text.to_owned(),
            answer,
            trace: self.capture.then(trace),
            chain: matches!(self.turn.lane, Lane::Chain { .. }),
            user: Some(self.turn.user_id.clone()),
        };
        let mut plan = Plan::new(Change::Question(item), Vec::new());
        finish(self.messages, &mut plan, self.round, self.turn)?;
        Ok(plan)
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
                return Ok(property
                    .failed(Self::decision_error(property.messages, &error), || {
                        self.decisions.failed_primary(&error)
                    }));
            }
        };
        let (outcome, model) = self
            .resolve_property(claim, round.topic.category, &screened.outcome)
            .await?;
        Ok(match outcome {
            Ok(result) => property.complete(result, || screened.into_trace(model))?,
            Err(error) => property
                .failed(Self::generation_error(property.messages, &error), || {
                    FailedJudgment::review(&error, screened.into_trace(model))
                }),
        })
    }

    pub(super) async fn resolve_property(
        &self,
        claim: &crate::store::Claim,
        category: Category,
        outcome: &Screened<Scale, PropertyEvidence>,
    ) -> Result<Reviewed<'_>, Error> {
        Ok(match outcome {
            Screened::Final(result) => (Ok(*result), None),
            Screened::Review(evidence, input) => {
                self.store.check_review_lease(claim).await?;
                let result = self
                    .vertex
                    .review_property(*evidence, category, input)
                    .await;
                (result, Some(self.vertex.model()))
            }
        })
    }

    pub(super) async fn answer(
        &self,
        action: Action<'_>,
        round: &Round,
        question: Question<'_>,
    ) -> Result<Plan, Error> {
        let Action {
            claim,
            turn,
            messages,
        } = action;
        let followups = turn.initial_followups();
        let Some((body, next)) = classify(question, round, followups, |word| {
            self.catalog.canonical_name(word).is_some()
        }) else {
            return Ok(Plan::reply(messages.fixed("error.question_length")));
        };
        if let Some(reply) = rejection(action, question, round, body) {
            return Ok(reply);
        }
        let mut plan = match next {
            Next::Duplicate => {
                return Ok(Plan::reply(
                    messages.fixed("error.invalid_question.duplicate_question"),
                ));
            }
            Next::RateLimited(seconds) => {
                let mut plan = rate_limited(messages, seconds)?;
                if !followups.is_empty() {
                    plan.replies.extend(messages.round(round).status(None)?);
                }
                return Ok(plan);
            }
            Next::Exact => guess(action, round, body, Guess::Exact)?,
            Next::Verify => {
                let result = self.verify_guess(claim, round, body).await?;
                let Resolved::Judged(decision) = result else {
                    return Ok(decline(messages, &result));
                };
                guess(action, round, body, decision)?
            }
            Next::Answer(text) => {
                let property = PropertyTurn {
                    messages,
                    round,
                    turn,
                    text,
                    capture: self.writer.captures_replays()?,
                };
                return self.answer_property(claim, property).await;
            }
        };
        finish(messages, &mut plan, round, turn)?;
        Ok(plan)
    }
}

fn finish(messages: &Messages<'_>, plan: &mut Plan, round: &Round, turn: &Turn) -> Rendered<()> {
    let outcome = match &plan.mutation.change {
        Change::Question(item) => Outcome::Answer(item.answer),
        Change::Guess { result, .. } if !plan.mutation.change.completed() => {
            Outcome::Guess(result.verdict())
        }
        _ => return Ok(()),
    };
    let skipped = turn.resume_stored_questions(messages, plan, outcome)?;
    if let Change::Question(item) = &plan.mutation.change {
        plan.replies
            .insert(0, messages.round(round).status_reply(Some(item), skipped)?);
    } else if let Some(text) = skipped
        && let Some(Reply::Text(first)) = plan.replies.first_mut()
    {
        first.push_str("\n\n");
        first.push_str(&text);
    }
    Ok(())
}

fn rate_limited(messages: &Messages<'_>, seconds: u64) -> Rendered<Plan> {
    messages
        .render(
            "error.guess_rate_limit",
            &[
                ("totalSeconds", "30"),
                ("remainingSeconds", &seconds.to_string()),
            ],
        )
        .map(Plan::reply)
}

fn decline<T>(messages: &Messages<'_>, resolved: &Resolved<T>) -> Plan {
    let key = match resolved {
        Resolved::Invalid => "error.invalid_question.default",
        Resolved::PolicyViolation => "error.ai_safety_block",
        Resolved::ResearchRequired => "error.decision_needs_research",
        Resolved::Judged(_) => unreachable!("judged turns have an outcome"),
    };
    Plan::reply(messages.fixed(key))
}

fn guess(action: Action<'_>, round: &Round, text: &str, result: Guess) -> Rendered<Plan> {
    let messages = action.messages;
    let verdict = result.verdict();
    let reply = match verdict {
        Verdict::Accept => messages.round(round).success()?,
        Verdict::Close => messages.fixed("answer.close_call"),
        Verdict::Reject => messages.render(
            "answer.wrong_guess",
            &[
                ("nickname", &action.turn.display_name(messages)),
                ("guess", text),
            ],
        )?,
    };
    Ok(Plan::new(
        Change::Guess {
            text: text.into(),
            result,
        },
        vec![Reply::Text(reply)],
    ))
}
