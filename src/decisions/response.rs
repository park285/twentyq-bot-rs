use std::collections::BTreeMap;

use serde::Deserialize;

use super::{
    Assessment, Error, Evaluation, Panel, Scale, StatusCode, Thresholds, Usage, Verdict, Vote,
};

const PROBABILITY_TOLERANCE: f64 = 1e-5;

#[derive(Deserialize)]
struct Response {
    prompt_feedback: Option<Feedback>,
    #[serde(default)]
    answers: BTreeMap<String, Answer>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Feedback {
    block_reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    #[serde(rename = "type")]
    kind: String,
    choice: String,
    confidence: f64,
    probabilities: BTreeMap<String, f64>,
}

impl Answer {
    fn validate(&self, question: &super::questions::Choice) -> Result<(), Error> {
        let probabilities = &self.probabilities;
        let selected = *probabilities
            .get(&self.choice)
            .ok_or(Error::InvalidResponse)?;
        if self.kind != "choice"
            || probabilities
                .keys()
                .map(String::as_str)
                .ne(question.criteria.keys().copied())
            || !(0.0..=1.0).contains(&self.confidence)
            || probabilities
                .values()
                .any(|p| !(0.0..=1.0).contains(p) || *p > selected)
            || (probabilities.values().sum::<f64>() - 1.0).abs() > PROBABILITY_TOLERANCE
            || (self.confidence - selected).abs() > PROBABILITY_TOLERANCE
        {
            return Err(Error::InvalidResponse);
        }
        Ok(())
    }

    fn certain(&self, threshold: f64) -> bool {
        self.confidence >= threshold
            && self
                .probabilities
                .iter()
                .all(|(id, p)| id == &self.choice || *p < self.probabilities[&self.choice])
    }
}

pub(super) struct Validated(Response);

pub(super) fn validate(
    questions: &super::questions::Questions,
    bytes: &[u8],
) -> Result<Validated, Error> {
    let response: Response = jsonv::from_bytes(bytes).map_err(|_| Error::InvalidResponse)?;
    if response
        .prompt_feedback
        .as_ref()
        .and_then(|feedback| feedback.block_reason.as_ref())
        .is_some()
    {
        return Err(Error::Blocked);
    }
    if response.answers.len() != questions.len()
        || response.usage.is_some_and(|usage| {
            usage.total_output_tokens != 0 || usage.total_tokens != usage.total_input_tokens
        })
    {
        return Err(Error::InvalidResponse);
    }
    for (&name, question) in questions {
        response
            .answers
            .get(name)
            .ok_or(Error::InvalidResponse)?
            .validate(question)?;
    }
    Ok(Validated(response))
}

impl Validated {
    fn assess<T>(
        &self,
        thresholds: Thresholds,
        evaluate: impl FnOnce() -> Result<Assessment<T>, Error>,
    ) -> Result<Evaluation<T>, Error> {
        let scope = self.get("scope")?;
        let result = match scope.choice.as_str() {
            _ if !scope.certain(thresholds.scope) => Assessment::Abstained,
            "play" => evaluate()?,
            "blocked" => Assessment::PolicyViolation,
            "invalid" => Assessment::Invalid,
            "research" => Assessment::ResearchRequired,
            "other" => Assessment::Abstained,
            _ => return Err(Error::InvalidResponse),
        };
        Ok(Evaluation {
            result,
            usage: self.0.usage,
        })
    }

    fn get(&self, key: &str) -> Result<&Answer, Error> {
        self.0.answers.get(key).ok_or(Error::InvalidResponse)
    }

    pub fn answer(&self, thresholds: Thresholds) -> Result<Evaluation<Scale>, Error> {
        self.assess(thresholds, || {
            let answer = self.get("answer")?;
            if !answer.certain(thresholds.answer) {
                return Ok(Assessment::Abstained);
            }
            Ok(Assessment::Judged(match answer.choice.as_str() {
                "yes" => Scale::Yes,
                "usually_yes" => Scale::UsuallyYes,
                "usually_no" => Scale::UsuallyNo,
                "no" => Scale::No,
                "other" => return Ok(Assessment::Abstained),
                _ => return Err(Error::InvalidResponse),
            }))
        })
    }

    fn vote(&self, key: &str, thresholds: Thresholds) -> Result<Option<Vote>, Error> {
        let answer = self.get(key)?;
        let verdict = match answer.choice.as_str() {
            "ACCEPT" => Verdict::Accept,
            "CLOSE" => Verdict::Close,
            "REJECT" => Verdict::Reject,
            "other" => return Ok(None),
            _ => return Err(Error::InvalidResponse),
        };
        let min = if verdict == Verdict::Accept {
            thresholds.accept
        } else {
            thresholds.other_verdict
        };
        Ok(answer.certain(min).then_some(Vote {
            verdict,
            confidence: answer.confidence,
        }))
    }

    pub fn guess(&self, thresholds: Thresholds) -> Result<Evaluation<Panel>, Error> {
        self.assess(thresholds, || {
            let vote = |key| self.vote(key, thresholds);
            match (vote("identity")?, vote("alias")?, vote("boundary")?) {
                (Some(identity), Some(alias), Some(boundary)) => Ok(Assessment::Judged(Panel {
                    identity,
                    alias,
                    boundary,
                    consensus: thresholds.consensus,
                })),
                _ => Ok(Assessment::Abstained),
            }
        })
    }
}

pub(super) fn bad_request(bytes: &[u8]) -> Error {
    #[derive(Deserialize)]
    struct Body {
        error: Detail,
    }
    #[derive(Deserialize)]
    struct Detail {
        code: String,
    }

    if let Ok(body) = jsonv::from_bytes::<Body>(bytes)
        && matches!(
            body.error.code.as_str(),
            "safety" | "prohibited_content" | "blocklist" | "image_safety" | "content_blocked"
        )
    {
        Error::Blocked
    } else {
        Error::Http(StatusCode::BAD_REQUEST)
    }
}
