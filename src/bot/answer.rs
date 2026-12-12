use super::{Action, Bot, Error};
use crate::command::{Condition, Participation, Question};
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
    pub(super) async fn answer(
        &self,
        action: Action<'_>,
        round: &Round,
        prompt: Prompt<'_>,
    ) -> Result<Plan, Error> {
        let Action { claim, turn } = action;
        let Prompt { question, chain } = prompt;
        let (Question::Guess(input) | Question::Property(input)) = question;
        if crate::guard::blocks(input) {
            return Ok(Plan::reply(fixed("error.ai_safety_block")));
        }
        let (mut plan, outcome) = match round.classify(question) {
            Next::Duplicate => {
                let mut reply = Plan::reply(fixed("error.invalid_question.duplicate_question"));
                reply.participation = Participation::Register;
                return Ok(reply);
            }
            Next::RateLimited(seconds) if matches!(turn.lane, Lane::Chain { .. }) => {
                return Err(Error::Cooldown(seconds));
            }
            Next::RateLimited(seconds) => return Ok(rate_limited(seconds)),
            Next::Exact(text) => guess(turn, round, text, Guess::Exact),
            Next::Verify(text) => {
                self.store.begin_model(claim).await?;
                let result = self.decisions.verify(&round.topic, text).await?.result;
                let Assessment::Judged(panel) = result else {
                    return Ok(decline(&result));
                };
                guess(turn, round, text, Guess::Judged(panel))
            }
            Next::Answer(text) => {
                self.store.begin_model(claim).await?;
                let result = self
                    .decisions
                    .answer(&round.topic, text, &round.recent())
                    .await?
                    .result;
                let Assessment::Judged(scale) = result else {
                    return Ok(decline(&result));
                };
                property(turn, round, text, scale)
            }
        };
        plan.participation = Participation::Register;
        if !plan.change.completed() {
            if let Some(chain) = chain {
                chain.apply(&mut plan, turn, outcome);
            } else if matches!(turn.lane, Lane::Chain { more: true }) {
                plan.continue_chain = true;
                plan.replies.clear();
            }
        }
        Ok(plan)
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
            let skipped = render(
                "chain.condition_not_met",
                &[("questions", &rest.join(", "))],
            );
            if let Some(Reply::Text(first)) = plan.replies.first_mut() {
                first.push_str("\n\n");
                first.push_str(&skipped);
            }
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
        plan.replies.push(Reply::Notice(notice));
    }
}
