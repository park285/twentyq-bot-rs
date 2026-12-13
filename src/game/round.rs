use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{Exchange, Scale, Topic, Verdict, equality_key};
use crate::decisions::{Panel, ReviewedGuess};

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
        self.eligible_players.len().clamp(1, 3)
    }

    pub(crate) fn valid(&self) -> bool {
        let mut members = std::collections::HashSet::new();
        self.eligible_players
            .iter()
            .all(|u| !u.is_empty() && members.insert(u))
            && self.approvals.contains(&self.initiator)
            && self.approvals.iter().all(|u| members.remove(u))
            && self.approvals.len() < self.required()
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
    pub chain: bool,
    pub user: Option<String>,
}

pub struct Hint {
    pub text: String,
    pub after: usize,
}

pub struct Round {
    pub topic: Topic,
    pub created_at: i64,
    pub expires_at: i64,
    pub questions: Vec<QuestionRecord>,
    pub hint: Option<Hint>,
    pub wrong: Vec<String>,
    pub players: BTreeMap<String, String>,
    pub ballot: Option<Ballot>,
    pub guess_wait: u64,
}

pub enum Next<'a> {
    Duplicate,
    Answer(&'a str),
    Exact(&'a str),
    Verify(&'a str),
    RateLimited(u64),
}

impl Round {
    pub(crate) fn classify<'a>(&self, question: crate::command::Question<'a>) -> Next<'a> {
        use crate::command::Question;
        match question {
            Question::Guess(_) if self.guess_wait > 0 => Next::RateLimited(self.guess_wait),
            Question::Guess(guess) => {
                if super::exact_guess(guess, &self.topic.name) {
                    Next::Exact(guess)
                } else {
                    Next::Verify(guess)
                }
            }
            Question::Property(text) => {
                let key = equality_key(text);
                if self
                    .questions
                    .iter()
                    .any(|entry| equality_key(&entry.question) == key)
                {
                    Next::Duplicate
                } else {
                    Next::Answer(text)
                }
            }
        }
    }

    pub(crate) fn recent(&self) -> Vec<Exchange<'_>> {
        self.questions[self.questions.len().saturating_sub(40)..]
            .iter()
            .map(|q| Exchange {
                question: &q.question,
                answer: q.answer,
            })
            .collect()
    }

    pub(crate) fn propose(&self, user: &str, now: i64) -> VoteResult {
        let mut players: Vec<_> = self.players.keys().cloned().collect();
        if !self.players.contains_key(user) {
            players.push(user.to_owned());
        }
        if players.len() == 1 {
            return VoteResult::Finish;
        }
        if let Some(ballot) = &self.ballot {
            return VoteResult::Refresh(ballot.clone());
        }
        VoteResult::Open(Ballot {
            initiator: user.to_owned(),
            eligible_players: players,
            approvals: vec![user.to_owned()],
            created_at: now,
        })
    }

    pub(crate) fn approve(&self, user: &str) -> VoteResult {
        let Some(vote) = &self.ballot else {
            return VoteResult::Missing;
        };
        if !vote.eligible_players.iter().any(|v| v == user) {
            return VoteResult::Ineligible;
        }
        if vote.approvals.iter().any(|v| v == user) {
            return VoteResult::AlreadyVoted;
        }
        if vote.approvals.len() + 1 >= vote.required() {
            return VoteResult::Finish;
        }
        let mut next = vote.clone();
        next.approvals.push(user.to_owned());
        VoteResult::Progress(next)
    }
}

pub enum Guess {
    Exact,
    Judged(Panel),
    Reviewed(ReviewedGuess),
}

impl Guess {
    pub(crate) fn verdict(&self) -> Verdict {
        match self {
            Self::Exact => Verdict::Accept,
            Self::Judged(panel) => panel.verdict(),
            Self::Reviewed(review) => review.result,
        }
    }
}

pub enum Change {
    None,
    Start(Topic),
    Question(QuestionRecord),
    Hint(String),
    Guess { text: String, result: Guess },
    Ballot(Ballot),
    Surrender,
    Clear,
}

impl Change {
    pub(crate) fn completed(&self) -> bool {
        matches!(self, Self::Surrender | Self::Clear)
            || matches!(self, Self::Guess { result, .. } if result.verdict() == Verdict::Accept)
    }
}
