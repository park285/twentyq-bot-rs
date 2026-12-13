use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
mod corpus;
pub use corpus::Corpus;

use super::{
    Assessment, Error, MAX_RESPONSE, MODEL, PrimaryGuess, Scale, Thresholds, Verdict, questions,
    response,
};

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Task {
    Property,
    Guess,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    model: String,
    task: Task,
    expected: String,
    response: jsonv::RawJson,
}

pub struct LabeledResponse {
    task: Task,
    expected: String,
    answer: response::Validated,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Weights {
    pub wrong: u64,
    pub false_accept: u64,
    pub missed_accept: u64,
    pub missed_policy_violation: u64,
    pub abstention: u64,
}

type Confusion = BTreeMap<Task, BTreeMap<String, BTreeMap<&'static str, u64>>>;

#[derive(Default, Serialize)]
pub struct Scorecard {
    samples: u64,
    correct: u64,
    wrong: u64,
    abstained: u64,
    expected_abstention: u64,
    withheld_accept: u64,
    false_accept: u64,
    missed_accept: u64,
    missed_policy_violation: u64,
    confusion: Confusion,
}

impl Scorecard {
    pub const fn samples(&self) -> u64 {
        self.samples
    }

    pub fn cost(&self, weights: Weights) -> Option<u64> {
        [
            (self.wrong, weights.wrong),
            (self.false_accept, weights.false_accept),
            (self.missed_accept, weights.missed_accept),
            (
                self.missed_policy_violation,
                weights.missed_policy_violation,
            ),
            (
                self.abstained - self.expected_abstention,
                weights.abstention,
            ),
        ]
        .into_iter()
        .try_fold(0_u64, |total, (count, cost)| {
            total.checked_add(count.checked_mul(cost)?)
        })
    }

    pub fn record(&mut self, line: &str, thresholds: Thresholds) -> Result<(), Error> {
        let sample = LabeledResponse::parse(line)?;
        self.record_response(&sample, thresholds).map(|_| ())
    }

    pub fn record_response(
        &mut self,
        sample: &LabeledResponse,
        thresholds: Thresholds,
    ) -> Result<bool, Error> {
        let observed = sample.predict(thresholds)?;
        let matches = observed == sample.expected;
        self.samples += 1;
        if observed == "abstained" {
            self.abstained += 1;
            self.expected_abstention += u64::from(sample.expected == "abstained");
            self.withheld_accept += u64::from(sample.expected == "ACCEPT");
        } else if sample.expected == observed {
            self.correct += 1;
        } else {
            self.wrong += 1;
            self.false_accept += u64::from(observed == "ACCEPT");
            self.missed_accept += u64::from(sample.expected == "ACCEPT");
            self.missed_policy_violation += u64::from(sample.expected == "policy_violation");
        }
        *self
            .confusion
            .entry(sample.task)
            .or_default()
            .entry(sample.expected.clone())
            .or_default()
            .entry(observed)
            .or_default() += 1;
        Ok(matches)
    }
}

impl Task {
    fn valid(self, label: &str) -> bool {
        matches!(
            label,
            "policy_violation" | "invalid" | "research_required" | "abstained"
        ) || match self {
            Self::Property => [Scale::Yes, Scale::UsuallyYes, Scale::UsuallyNo, Scale::No]
                .iter()
                .any(|s| s.text() == label),
            Self::Guess => matches!(label, "ACCEPT" | "CLOSE" | "REJECT"),
        }
    }
}

impl LabeledResponse {
    pub fn parse(line: &str) -> Result<Self, Error> {
        let sample: Sample = jsonv::from_str(line).map_err(|_| Error::InvalidInput)?;
        if sample.model != MODEL {
            return Err(Error::InvalidInput);
        }
        Self::validate(sample.task, &sample.expected, &sample.response)
    }

    fn validate(task: Task, expected: &str, response: &jsonv::RawJson) -> Result<Self, Error> {
        if !task.valid(expected) {
            return Err(Error::InvalidInput);
        }
        let raw = response.as_str().as_bytes();
        if raw.len() > MAX_RESPONSE {
            return Err(Error::TooLarge);
        }
        let questions = match task {
            Task::Property => questions::property_questions(),
            Task::Guess => questions::guess_questions(),
        };
        Ok(Self {
            task,
            expected: expected.to_owned(),
            answer: response::validate(&questions, raw)?,
        })
    }

    fn predict(&self, thresholds: Thresholds) -> Result<&'static str, Error> {
        match self.task {
            Task::Property => Ok(label(self.answer.answer(thresholds)?.result, Scale::text)),
            Task::Guess => Ok(label(
                self.answer.guess(thresholds)?.result,
                |guess: PrimaryGuess| match guess.verdict() {
                    Verdict::Accept => "ACCEPT",
                    Verdict::Close => "CLOSE",
                    Verdict::Reject => "REJECT",
                },
            )),
        }
    }
}

fn label<T>(result: Assessment<T>, judged: impl FnOnce(T) -> &'static str) -> &'static str {
    match result {
        Assessment::Judged(value) => judged(value),
        Assessment::Invalid => "invalid",
        Assessment::PolicyViolation => "policy_violation",
        Assessment::ResearchRequired => "research_required",
        Assessment::Abstained => "abstained",
    }
}
