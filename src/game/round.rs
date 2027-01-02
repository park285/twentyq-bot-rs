use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::judgment::{PrimaryGuess, ReviewedGuess};
use super::{Exchange, MAX_QUESTIONS, Scale, Topic, Verdict, equality_key};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ballot {
    pub initiator: String,
    pub eligible_players: Vec<String>,
    pub approvals: Vec<String>,
    pub created_at: i64,
}

impl Ballot {
    pub(crate) fn required(&self) -> usize {
        Self::required_for(self.eligible_players.len())
    }

    fn required_for(count: usize) -> usize {
        (count / 2 + 1).min(3)
    }

    fn refreshed(&self, eligible: Vec<&String>) -> Self {
        Self {
            initiator: self.initiator.clone(),
            eligible_players: eligible.into_iter().cloned().collect(),
            approvals: self.approvals.clone(),
            created_at: self.created_at,
        }
    }

    fn valid_members(&self) -> bool {
        let mut members = std::collections::HashSet::new();
        self.eligible_players
            .iter()
            .all(|u| !u.is_empty() && members.insert(u))
            && self.approvals.contains(&self.initiator)
            && self.approvals.iter().all(|u| members.remove(u))
    }

    pub(crate) fn valid(&self) -> bool {
        self.valid_members() && self.approvals.len() < self.required()
    }

    pub(crate) fn valid_stored(&self) -> bool {
        self.valid_members() && self.approvals.len() < self.eligible_players.len().clamp(1, 3)
    }
}

pub enum VoteResult {
    Finish,
    Open(Ballot),
    Refresh(Ballot),
    Progress(Ballot),
    Missing,
    Ineligible,
    AlreadyVoted,
}

pub struct QuestionRecord {
    pub question: String,
    pub answer: Scale,
    pub trace: Option<crate::decisions::PropertyTrace>,
    pub chain: bool,
    pub user: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HintStage {
    Unnarrowed,
    Stalled,
    Narrowed,
    Exhausted,
}

impl HintStage {
    pub(crate) const ALL: [Self; 4] = [
        Self::Unnarrowed,
        Self::Stalled,
        Self::Narrowed,
        Self::Exhausted,
    ];

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Unnarrowed => 0,
            Self::Stalled => 1,
            Self::Narrowed => 2,
            Self::Exhausted => 3,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Unnarrowed => "unnarrowed",
            Self::Stalled => "stalled",
            Self::Narrowed => "narrowed",
            Self::Exhausted => "exhausted",
        }
    }

    pub(crate) const fn is_narrowed(self) -> bool {
        matches!(self, Self::Narrowed | Self::Exhausted)
    }
}

fn positive_score(history: &[Exchange<'_>]) -> usize {
    history
        .iter()
        .map(|item| match item.answer {
            Scale::Yes => 2,
            Scale::UsuallyYes => 1,
            Scale::UsuallyNo | Scale::No => 0,
        })
        .sum()
}

fn is_narrowed(history: &[Exchange<'_>], wrong_guesses: &[String]) -> bool {
    if !wrong_guesses.is_empty() || history.len() >= 22 {
        return true;
    }
    let score = positive_score(history);
    score >= 8 || (history.len() >= 7 && score >= 5)
}

fn is_stalled(history: &[Exchange<'_>]) -> bool {
    let trailing_negatives = history.last_chunk::<4>().is_some_and(|tail| {
        tail.iter()
            .all(|item| matches!(item.answer, Scale::No | Scale::UsuallyNo))
    });
    trailing_negatives || (history.len() >= 6 && positive_score(history) <= 2)
}

pub fn hint_stage(history: &[Exchange<'_>], wrong_guesses: &[String]) -> HintStage {
    if history.len() == MAX_QUESTIONS {
        HintStage::Exhausted
    } else if is_narrowed(history, wrong_guesses) {
        HintStage::Narrowed
    } else if is_stalled(history) {
        HintStage::Stalled
    } else {
        HintStage::Unnarrowed
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HintMeta {
    pub stage: HintStage,
    pub scales: Vec<Scale>,
}

impl HintMeta {
    pub(crate) fn valid(&self) -> bool {
        let max = if self.stage.is_narrowed() { 1 } else { 2 };
        (1..=max).contains(&self.scales.len())
    }
}

pub struct Hint {
    pub text: String,
    pub after: usize,
    pub meta: Option<HintMeta>,
}

pub const MAX_WRONG_SHOWN: usize = 10;

#[derive(Default)]
pub struct WrongGuesses {
    pub recent: Vec<String>,
    pub total: usize,
}

pub struct Round {
    pub topic: Topic,
    pub created_at: i64,
    pub expires_at: i64,
    pub questions: Vec<QuestionRecord>,
    pub hints: Vec<Hint>,
    pub wrong: WrongGuesses,
    pub players: BTreeMap<String, String>,
    pub ballot: Option<Ballot>,
    pub guess_wait: u64,
}

pub enum Next {
    Duplicate,
    Answer,
    Exact,
    Verify,
    RateLimited(u64),
}

impl Round {
    fn matching_body<'a>(&self, guess: &'a str) -> Option<&'a str> {
        let input = super::LiteralGuess::new(guess);
        crate::topics::answer_names(&self.topic)
            .filter_map(|target| input.matching_body(target))
            .max_by_key(|body| body.len())
    }

    pub(crate) fn checked_body<'a>(
        &self,
        question: crate::command::Question<'a>,
        known: impl Fn(&str) -> bool,
    ) -> Option<(&'a str, bool)> {
        use crate::command::Question;
        let literal = match question {
            Question::Guess(raw) => self.matching_body(raw),
            Question::Property(_) => None,
        };
        Some((question.checked_body(known, literal)?, literal.is_some()))
    }

    pub(crate) fn classify<'a>(
        &self,
        question: crate::command::Question<'a>,
        known: impl Fn(&str) -> bool,
    ) -> Option<(&'a str, Next)> {
        use crate::command::Question;
        let (body, exact) = self.checked_body(question, known)?;
        let next = match question {
            Question::Guess(_) if self.guess_wait > 0 => Next::RateLimited(self.guess_wait),
            Question::Guess(_) if exact => Next::Exact,
            Question::Guess(_) => Next::Verify,
            Question::Property(_) => {
                let key = equality_key(body);
                if self
                    .questions
                    .iter()
                    .any(|entry| equality_key(&entry.question) == key)
                {
                    Next::Duplicate
                } else {
                    Next::Answer
                }
            }
        };
        Some((body, next))
    }

    pub(crate) fn recent(&self) -> Vec<Exchange<'_>> {
        self.questions[self.questions.len().saturating_sub(MAX_QUESTIONS)..]
            .iter()
            .map(|q| Exchange {
                question: &q.question,
                answer: q.answer,
            })
            .collect()
    }

    fn eligible<'a>(&'a self, ballot: &'a Ballot) -> Vec<&'a String> {
        let mut players: Vec<_> = ballot
            .eligible_players
            .iter()
            .chain(self.players.keys())
            .collect();
        players.sort_unstable();
        players.dedup();
        players
    }

    pub(crate) fn propose(&self, user: &str, now: i64) -> VoteResult {
        if !self.players.is_empty() && !self.players.contains_key(user) {
            return VoteResult::Ineligible;
        }
        if let Some(ballot) = &self.ballot {
            let eligible = self.eligible(ballot);
            if ballot.approvals.len() >= Ballot::required_for(eligible.len()) {
                return VoteResult::Finish;
            }
            return VoteResult::Refresh(ballot.refreshed(eligible));
        }
        if self.players.len() <= 1 {
            return VoteResult::Finish;
        }
        VoteResult::Open(Ballot {
            initiator: user.to_owned(),
            eligible_players: self.players.keys().cloned().collect(),
            approvals: vec![user.to_owned()],
            created_at: now,
        })
    }

    pub(crate) fn approve(&self, user: &str) -> VoteResult {
        let Some(vote) = &self.ballot else {
            return VoteResult::Missing;
        };
        if !self.players.contains_key(user) && !vote.eligible_players.iter().any(|v| v == user) {
            return VoteResult::Ineligible;
        }
        if vote.approvals.iter().any(|v| v == user) {
            return VoteResult::AlreadyVoted;
        }
        let eligible = self.eligible(vote);
        if vote.approvals.len() + 1 >= Ballot::required_for(eligible.len()) {
            return VoteResult::Finish;
        }
        let mut next = vote.refreshed(eligible);
        next.approvals.push(user.to_owned());
        VoteResult::Progress(next)
    }
}

pub enum Guess {
    Exact,
    Judged(PrimaryGuess),
    Reviewed(ReviewedGuess),
}

impl Guess {
    pub(crate) fn verdict(&self) -> Verdict {
        match self {
            Self::Exact => Verdict::Accept,
            Self::Judged(primary) => primary.verdict(),
            Self::Reviewed(review) => review.result(),
        }
    }
}

pub enum Change {
    None,
    Start(Topic),
    Question(QuestionRecord),
    Hint { text: String, meta: HintMeta },
    Guess { text: String, result: Guess },
    Ballot(Ballot),
    Surrender,
    ForceEnd,
    Clear,
}

impl Change {
    pub(crate) fn completed(&self) -> bool {
        matches!(self, Self::Surrender | Self::ForceEnd | Self::Clear)
            || matches!(self, Self::Guess { result, .. } if result.verdict() == Verdict::Accept)
    }
}

#[cfg(test)]
mod tests;
