use super::{Action, Bot, Error};
use crate::command::{Condition, Question};
use crate::decisions::Assessment;
use crate::game::round::{Change, Guess, Next, QuestionRecord, Round};
use crate::game::{Outcome, Verdict};
use crate::messages::{fixed, render};
use crate::turn::{Lane, Plan, Reply, Turn};

pub(super) struct Prompt<'a> {
    question: Question<'a>,
    chain: Option<Chain<'a>>,
}

struct Chain<'a> {
    condition: Condition,
    rest: &'a [&'a str],
}

impl<'a> Prompt<'a> {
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

impl Bot {
    async fn verify_guess(
        &self,
        claim: &crate::store::Claim,
        round: &Round,
        text: &str,
    ) -> Result<Assessment<Guess>, Error> {
        self.store.begin_model(claim).await?;
        let screened = self.decisions.screen_guess(&round.topic, text).await?;
        if self.review_enabled
            && let Some((evidence, input)) = screened.review
        {
            self.store.check_review_lease(claim).await?;
            if let Some(judgment) = self.vertex.review_guess(evidence, &input).await {
                return Ok(Assessment::Judged(Guess::Reviewed(judgment)));
            }
        }
        Ok(screened.evaluation.result.map(Guess::Judged))
    }

    async fn resolve_property(
        &self,
        claim: &crate::store::Claim,
        round: &Round,
        text: &str,
    ) -> Result<Assessment<crate::game::Scale>, Error> {
        self.store.begin_model(claim).await?;
        let screened = self
            .decisions
            .screen_property(&round.topic, text, &round.recent())
            .await?;
        if self.review_enabled
            && let Some((evidence, input)) = screened.review
        {
            self.store.check_review_lease(claim).await?;
            if let Some(answer) = self.vertex.review_property(evidence, &input).await {
                return Ok(Assessment::Judged(answer));
            }
        }
        Ok(screened.evaluation.result)
    }

    pub(super) async fn answer(
        &self,
        action: Action<'_>,
        round: &Round,
        prompt: Prompt<'_>,
    ) -> Result<Plan, Error> {
        let Action { claim, turn } = action;
        let Prompt { question, chain } = prompt;
        let (Question::Guess(input) | Question::Property(input)) = question;
        let rest = chain.as_ref().map_or(&[][..], |chain| chain.rest);
        if input.chars().nth(250).is_some() || rest.iter().any(|q| q.chars().nth(250).is_some()) {
            return Ok(Plan::reply(fixed("error.question_length")));
        }
        if matches!(question, Question::Property(_)) && round.questions.len() >= 40 {
            return Ok(Plan::reply(fixed("error.round_limit")));
        }
        if crate::guard::blocks(input) || rest.iter().any(|q| crate::guard::blocks(q)) {
            return Ok(Plan::reply(fixed("error.ai_safety_block")));
        }
        let (mut plan, outcome) = match round.classify(question) {
            Next::Duplicate => {
                return Ok(Plan::reply(fixed(
                    "error.invalid_question.duplicate_question",
                )));
            }
            Next::RateLimited(seconds) => return Ok(rate_limited(seconds)),
            Next::Exact(text) => guess(turn, round, text, Guess::Exact),
            Next::Verify(text) => {
                let result = self.verify_guess(claim, round, text).await?;
                let Assessment::Judged(decision) = result else {
                    return Ok(decline(&result));
                };
                guess(turn, round, text, decision)
            }
            Next::Answer(text) => {
                let result = self.resolve_property(claim, round, text).await?;
                let Assessment::Judged(scale) = result else {
                    return Ok(decline(&result));
                };
                property(turn, round, text, scale)
            }
        };
        finish(&mut plan, turn, outcome, chain);
        Ok(plan)
    }
}

fn finish(plan: &mut Plan, turn: &Turn, outcome: Outcome, chain: Option<Chain<'_>>) {
    if !plan.change.completed() {
        if let Some(chain) = chain {
            chain.apply(plan, turn, outcome);
        } else if let Lane::Chain {
            more: true,
            condition,
            ..
        } = turn.lane
        {
            if outcome.continues(condition) {
                plan.continue_chain = true;
            } else {
                append_skipped(plan, &turn.chain_rest);
            }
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

fn decline<T>(assessment: &Assessment<T>) -> Plan {
    let key = match assessment {
        Assessment::Invalid => "error.invalid_question.default",
        Assessment::PolicyViolation => "error.ai_safety_block",
        Assessment::ResearchRequired => "error.decision_needs_research",
        Assessment::Abstained => "error.decision_uncertain",
        Assessment::Judged(_) => unreachable!("judged turns have an outcome"),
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

fn property(turn: &Turn, round: &Round, text: &str, scale: crate::game::Scale) -> (Plan, Outcome) {
    let item = QuestionRecord {
        question: text.to_owned(),
        answer: scale,
        chain: matches!(turn.lane, Lane::Chain { .. }),
        user: Some(turn.user_id.clone()),
    };
    let replies = round.status(Some(&item));
    (
        Plan::new(Change::Question(item), replies),
        Outcome::Answer(scale),
    )
}
impl Chain<'_> {
    fn apply(self, plan: &mut Plan, turn: &Turn, outcome: Outcome) {
        let Self { condition, rest } = self;
        if !outcome.continues(condition) {
            append_skipped(plan, rest);
            return;
        }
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
        plan.remaining = rest.iter().map(|s| (*s).to_owned()).collect();
        plan.chain_condition = condition;
        plan.replies.push(Reply::Notice(notice));
    }
}
