use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

use super::{Error, LabeledResponse, Scorecard, Task, Thresholds, questions::Batch};
use crate::category::Category;
use crate::game::{Exchange, Scale, Topic};
use crate::scope::digest;

type Step = (String, String);
type Previous = (String, Scale);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    category: Category,
    target: String,
    #[serde(default)]
    details: serde_json::Map<String, Value>,
    questions: Option<Vec<Step>>,
    history: Option<Vec<Previous>>,
    guess: Option<String>,
    expected: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    id: String,
    response: jsonv::RawJson,
}

struct Entry {
    request: Value,
    task: Task,
    expected: String,
}

#[derive(Default)]
pub struct Corpus {
    pending: BTreeMap<String, Entry>,
    local: usize,
}

impl Corpus {
    pub fn parse(lines: &str) -> Result<Self, Error> {
        let mut cases = Self::default();
        for line in lines.lines() {
            let scenario: Scenario = jsonv::from_str(line).map_err(|_| Error::InvalidInput)?;
            cases.scenario(scenario)?;
        }
        if cases.pending.is_empty() {
            return Err(Error::InvalidInput);
        }
        Ok(cases)
    }

    fn scenario(&mut self, scenario: Scenario) -> Result<(), Error> {
        if scenario.target.trim().is_empty() {
            return Err(Error::InvalidInput);
        }
        let topic = Topic {
            name: scenario.target,
            category: scenario.category,
            details: scenario.details,
        };
        let place_kind = scenario.questions.is_some()
            && topic.category == Category::Place
            && topic.declared_place_kind().is_some();
        if topic.model_details().len() + usize::from(place_kind) != topic.details.len() {
            return Err(Error::InvalidInput);
        }
        match (scenario.questions, scenario.guess, scenario.expected) {
            (Some(steps), None, None) if !steps.is_empty() => {
                self.conversation(
                    &topic,
                    scenario.history.as_deref().unwrap_or_default(),
                    &steps,
                )?;
            }
            (None, Some(guess), Some(expected)) if scenario.history.is_none() => {
                self.insert(Task::Guess, &expected, Batch::guess(&topic, &guess))?;
            }
            _ => return Err(Error::InvalidInput),
        }
        Ok(())
    }

    fn conversation<'a>(
        &mut self,
        topic: &Topic,
        prefix: &'a [Previous],
        steps: &'a [Step],
    ) -> Result<(), Error> {
        if prefix.iter().any(|(text, _)| text.trim().is_empty()) {
            return Err(Error::InvalidInput);
        }
        let mut history: Vec<_> = prefix
            .iter()
            .map(|(question, answer)| Exchange {
                question: question.trim(),
                answer: *answer,
            })
            .collect();
        for (text, expected) in steps {
            self.insert(
                Task::Property,
                expected,
                Batch::property(topic, text, &history),
            )?;
            if let Ok(answer) = expected.parse::<Scale>() {
                history.push(Exchange {
                    question: text.trim(),
                    answer,
                });
            }
        }
        Ok(())
    }

    fn insert(
        &mut self,
        task: Task,
        expected: &str,
        batch: Result<Batch, Error>,
    ) -> Result<(), Error> {
        if !task.valid(expected) {
            return Err(Error::InvalidInput);
        }
        let batch = match batch {
            Err(Error::Blocked) if expected == "policy_violation" => {
                self.local += 1;
                return Ok(());
            }
            result => result?,
        };
        let request = serde_json::to_value(batch).map_err(|_| Error::InvalidInput)?;
        let bytes = serde_json::to_vec(&request).map_err(|_| Error::InvalidInput)?;
        if bytes.len() > crate::decisions::MAX_REQUEST {
            return Err(Error::InvalidInput);
        }
        let id = digest(&bytes);
        let entry = Entry {
            task,
            expected: expected.into(),
            request,
        };
        if self.pending.insert(id, entry).is_some() {
            return Err(Error::InvalidInput);
        }
        Ok(())
    }

    pub fn requests(&self) -> impl ExactSizeIterator<Item = (&str, &Value)> {
        self.pending
            .iter()
            .map(|(id, item)| (id.as_str(), &item.request))
    }

    #[cfg(test)]
    pub(crate) fn labeled_inputs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.pending.values().map(|entry| {
            let input = entry.request["input"]
                .as_str()
                .expect("serialized decision input");
            (input, entry.expected.as_str())
        })
    }

    pub const fn local(&self) -> usize {
        self.local
    }

    pub fn take_response(&mut self, line: &str) -> Result<LabeledResponse, Error> {
        let Reply { id, response } = jsonv::from_str(line).map_err(|_| Error::InvalidInput)?;
        let item = self.pending.get(&id).ok_or(Error::InvalidInput)?;
        let sample = LabeledResponse::validate(item.task, &item.expected, &response)?;
        self.pending.remove(&id);
        Ok(sample)
    }

    pub fn evaluate(
        &mut self,
        line: &str,
        thresholds: Thresholds,
        card: &mut Scorecard,
    ) -> Result<bool, Error> {
        card.record_response(&self.take_response(line)?, thresholds)
    }

    pub const fn complete(&self) -> Result<(), Error> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(Error::InvalidInput)
        }
    }
}
