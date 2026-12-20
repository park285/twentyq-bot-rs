use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    Assessment, Error, Evaluation, GuessEvidence, PrimaryGuess, PropertyEvidence, Resolved, Scale,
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

#[derive(Clone, Deserialize, Serialize)]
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

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PropertyTrace {
    model: String,
    scope_min: f64,
    answer_min: f64,
    answers: BTreeMap<String, Answer>,
    pub(crate) review_model: Option<String>,
}

impl PropertyTrace {
    pub(crate) fn validate(&self, observed: Option<Scale>) -> Result<(), Error> {
        let limits = Thresholds::new(self.scope_min, self.answer_min, 1.0, 1.0)?;
        if self.model != super::MODEL
            || self
                .review_model
                .as_deref()
                .is_some_and(|model| !crate::vertex::valid_model_name(model))
        {
            return Err(Error::InvalidInput);
        }
        let response = self.response();
        let validated = validate(
            &super::questions::property_questions(),
            &serde_json::to_vec(&response).map_err(|_| Error::InvalidInput)?,
        )?;
        match (validated.property_route(limits)?, &self.review_model) {
            (Route::Final(Resolved::Judged(answer)), None) if Some(answer) == observed => Ok(()),
            (Route::Review(_), Some(_)) => Ok(()),
            _ => Err(Error::InvalidResponse),
        }
    }

    pub(crate) fn response(&self) -> serde_json::Value {
        serde_json::json!({"answers": self.answers})
    }

    #[cfg(test)]
    pub(crate) const fn limits(&self) -> (f64, f64) {
        (self.scope_min, self.answer_min)
    }
}

impl Validated {
    pub(super) fn into_trace(
        self,
        thresholds: Thresholds,
        review_model: Option<&str>,
    ) -> PropertyTrace {
        PropertyTrace {
            model: super::MODEL.to_owned(),
            scope_min: thresholds.scope,
            answer_min: thresholds.answer,
            answers: self.0.answers,
            review_model: review_model.map(str::to_owned),
        }
    }
}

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
    Final(Resolved<T>),
    Review(E),
}

pub(super) type PropertyRoute = Route<Scale, PropertyEvidence>;

impl<T: Copy, E> Route<T, E> {
    pub(super) fn assessment(&self) -> Assessment<T> {
        match self {
            Self::Final(result) => result.into_assessment(),
            Self::Review(_) => Assessment::Abstained,
        }
    }

    pub(super) fn split(self) -> (Assessment<T>, Option<E>) {
        match self {
            Self::Final(result) => (result.into_assessment(), None),
            Self::Review(value) => (Assessment::Abstained, Some(value)),
        }
    }
}

fn guarded_scope(scope: &Answer) -> bool {
    let top = scope.probabilities[&scope.choice];
    let blocked = scope.probabilities["blocked"];
    let research = scope.probabilities["research"];
    let peak = blocked.max(research);
    peak >= top || blocked + research >= 0.5 || (peak >= 0.25 && peak > scope.probabilities["play"])
}

impl Validated {
    fn assess<T, E>(
        &self,
        thresholds: Thresholds,
        evaluate: impl FnOnce(bool) -> Result<Route<T, E>, Error>,
    ) -> Result<Route<T, E>, Error> {
        self.assess_scope("scope", thresholds, evaluate)
    }

    fn assess_scope<T, E>(
        &self,
        scope_key: &str,
        thresholds: Thresholds,
        evaluate: impl FnOnce(bool) -> Result<Route<T, E>, Error>,
    ) -> Result<Route<T, E>, Error> {
        let scope = self.get(scope_key)?;
        if guarded_scope(scope) {
            let blocked = scope.probabilities["blocked"];
            let research = scope.probabilities["research"];
            return Ok(Route::Final(if blocked >= research {
                Resolved::PolicyViolation
            } else {
                Resolved::ResearchRequired
            }));
        }
        let certain = scope.unique() && scope.confidence >= thresholds.scope;
        if certain && scope.choice == "invalid" {
            return Ok(Route::Final(Resolved::Invalid));
        }
        evaluate(certain && scope.choice == "play")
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

    pub(super) fn property_route(&self, thresholds: Thresholds) -> Result<PropertyRoute, Error> {
        self.property_pair("scope", "answer", thresholds)
    }

    pub(super) fn hint_routes(
        &self,
        count: usize,
        thresholds: Thresholds,
    ) -> Result<Vec<PropertyRoute>, Error> {
        if count == 0 || count > super::questions::MAX_HINT_BATCH {
            return Err(Error::InvalidInput);
        }
        if count == 1 {
            return Ok(vec![self.property_route(thresholds)?]);
        }
        super::questions::HINT_SLOTS[..count]
            .iter()
            .map(|slot| self.property_pair(slot.scope, slot.answer, thresholds))
            .collect::<Result<Vec<_>, Error>>()
    }

    fn property_pair(
        &self,
        scope_key: &str,
        answer_key: &str,
        thresholds: Thresholds,
    ) -> Result<PropertyRoute, Error> {
        self.assess_scope(scope_key, thresholds, |play| {
            let answer = self.get(answer_key)?;
            let candidate = match answer.choice.as_str() {
                "yes" => Some(Scale::Yes),
                "usually_yes" => Some(Scale::UsuallyYes),
                "usually_no" => Some(Scale::UsuallyNo),
                "no" => Some(Scale::No),
                "other" => None,
                _ => return Err(Error::InvalidResponse),
            }
            .filter(|_| answer.unique());
            if play
                && ordinal_certain(answer, candidate, thresholds.answer)
                && let Some(scale) = candidate
            {
                return Ok(Route::Final(Resolved::Judged(scale)));
            }
            Ok(Route::Review(PropertyEvidence { candidate }))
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
                [
                    self.vote("identity")?,
                    self.vote("alias")?,
                    self.vote("boundary")?,
                ],
                thresholds.accept,
                thresholds.other_verdict,
                thresholds.consensus,
            );
            Ok(route_guess(play, evidence))
        })
    }
}

fn ordinal_certain(answer: &Answer, candidate: Option<Scale>, threshold: f64) -> bool {
    let Some(scale) = candidate else {
        return false;
    };
    if answer.confidence >= threshold {
        return true;
    }
    let (primary, partner, opposing) = match scale {
        Scale::UsuallyYes => ("usually_yes", "yes", ["usually_no", "no", "other"]),
        Scale::UsuallyNo => ("usually_no", "no", ["usually_yes", "yes", "other"]),
        Scale::Yes | Scale::No => return false,
    };
    let partner_prob = answer.probabilities[partner];
    let leading = answer.probabilities[primary];
    let combined = leading + partner_prob;
    let rounded_down = partner_prob > combined - leading;
    (combined >= threshold || (rounded_down && combined.next_up() >= threshold))
        && opposing
            .into_iter()
            .all(|key| partner_prob > answer.probabilities[key])
}

fn route_guess(play: bool, evidence: GuessEvidence) -> Route<PrimaryGuess, GuessEvidence> {
    if play {
        if let Some(panel) = evidence.certain_panel() {
            return Route::Final(Resolved::Judged(PrimaryGuess::Panel(panel)));
        }
        if evidence.certain_verdict() == Some(Verdict::Reject) {
            return Route::Final(Resolved::Judged(PrimaryGuess::Definite {
                evidence,
                verdict: Verdict::Reject,
            }));
        }
    }
    Route::Review(evidence)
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
