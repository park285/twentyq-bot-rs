use std::collections::BTreeMap;

use serde::Deserialize;

use super::{
    Assessment, Error, Evaluation, GuessEvidence, PrimaryGuess, PropertyEvidence, Scale,
    StatusCode, Thresholds, Usage, Verdict, Vote,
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

    fn unique(&self) -> bool {
        self.probabilities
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

pub(super) enum Route<T, E> {
    Final(Assessment<T>),
    Review(E),
}

impl<T, E> Route<T, E> {
    pub(super) fn split(self) -> (Assessment<T>, Option<E>) {
        match self {
            Self::Final(result) => (result, None),
            Self::Review(value) => (Assessment::Abstained, Some(value)),
        }
    }
}

impl Validated {
    fn assess<T, E>(
        &self,
        thresholds: Thresholds,
        evaluate: impl FnOnce(bool) -> Result<Route<T, E>, Error>,
    ) -> Result<Route<T, E>, Error> {
        let scope = self.get("scope")?;
        let certain = scope.unique() && scope.confidence >= thresholds.scope;
        let restricted = ["blocked", "invalid", "research"]
            .iter()
            .any(|&key| scope.probabilities[key] >= scope.probabilities[&scope.choice]);
        if !restricted {
            let protected = ["blocked", "invalid", "research"]
                .into_iter()
                .map(|key| scope.probabilities[key])
                .sum::<f64>();
            if protected >= 0.5
                || scope.probabilities["play"] <= protected
                || (certain && scope.choice == "other")
            {
                return Ok(Route::Final(Assessment::Abstained));
            }
            return evaluate(certain && scope.choice == "play");
        }
        Ok(Route::Final(match scope.choice.as_str() {
            _ if !certain => Assessment::Abstained,
            "blocked" => Assessment::PolicyViolation,
            "invalid" => Assessment::Invalid,
            "research" => Assessment::ResearchRequired,
            _ => return Err(Error::InvalidResponse),
        }))
    }

    pub(super) const fn evaluation<T>(&self, result: Assessment<T>) -> Evaluation<T> {
        Evaluation {
            result,
            usage: self.0.usage,
        }
    }

    fn get(&self, key: &str) -> Result<&Answer, Error> {
        self.0.answers.get(key).ok_or(Error::InvalidResponse)
    }

    pub fn answer(&self, thresholds: Thresholds) -> Result<Evaluation<Scale>, Error> {
        Ok(self.evaluation(self.property_route(thresholds)?.split().0))
    }

    pub(super) fn property_route(
        &self,
        thresholds: Thresholds,
    ) -> Result<Route<Scale, PropertyEvidence>, Error> {
        self.assess(thresholds, |play| {
            let answer = self.get("answer")?;
            let candidate = match answer.choice.as_str() {
                "yes" => Some(Scale::Yes),
                "usually_yes" => Some(Scale::UsuallyYes),
                "usually_no" => Some(Scale::UsuallyNo),
                "no" => Some(Scale::No),
                "other" => None,
                _ => return Err(Error::InvalidResponse),
            }
            .filter(|_| answer.unique());
            let certain = answer.confidence >= thresholds.answer;
            if certain && answer.unique() && candidate.is_none() {
                return Ok(Route::Final(Assessment::Abstained));
            }
            if play
                && certain
                && let Some(scale) = candidate
            {
                return Ok(Route::Final(Assessment::Judged(scale)));
            }
            Ok(Route::Review(PropertyEvidence { candidate, certain }))
        })
    }

    fn vote(&self, key: &str) -> Result<Option<Vote>, Error> {
        let answer = self.get(key)?;
        let verdict = match answer.choice.as_str() {
            "ACCEPT" => Verdict::Accept,
            "CLOSE" => Verdict::Close,
            "REJECT" => Verdict::Reject,
            "other" => return Ok(None),
            _ => return Err(Error::InvalidResponse),
        };
        Ok(answer.unique().then_some(Vote {
            verdict,
            confidence: answer.confidence,
        }))
    }

    pub fn guess(&self, thresholds: Thresholds) -> Result<Evaluation<PrimaryGuess>, Error> {
        Ok(self.evaluation(self.guess_route(thresholds)?.split().0))
    }

    pub(super) fn guess_route(
        &self,
        thresholds: Thresholds,
    ) -> Result<Route<PrimaryGuess, GuessEvidence>, Error> {
        self.assess(thresholds, |play| {
            let evidence = GuessEvidence::new(
                self.vote("identity")?,
                self.vote("alias")?,
                self.vote("boundary")?,
                thresholds,
            );
            Ok(route_guess(play, evidence))
        })
    }
}

fn route_guess(play: bool, evidence: GuessEvidence) -> Route<PrimaryGuess, GuessEvidence> {
    if play {
        if let Some(panel) = evidence.certain_panel() {
            return Route::Final(Assessment::Judged(PrimaryGuess::Panel(panel)));
        }
        if evidence.certain_verdict() == Some(Verdict::Reject) {
            return Route::Final(Assessment::Judged(PrimaryGuess::Definite {
                evidence,
                verdict: Verdict::Reject,
            }));
        }
    }
    if evidence.review_possible() {
        Route::Review(evidence)
    } else {
        Route::Final(Assessment::Abstained)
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
