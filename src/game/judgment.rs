use serde::Serialize;

use super::{Scale, Verdict};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolved<T> {
    Judged(T),
    Invalid,
    PolicyViolation,
    ResearchRequired,
}

impl<T> Resolved<T> {
    pub fn map<U>(self, convert: impl FnOnce(T) -> U) -> Resolved<U> {
        match self {
            Self::Judged(value) => Resolved::Judged(convert(value)),
            Self::Invalid => Resolved::Invalid,
            Self::PolicyViolation => Resolved::PolicyViolation,
            Self::ResearchRequired => Resolved::ResearchRequired,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Vote {
    pub verdict: Verdict,
    pub confidence: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Panel {
    pub identity: Vote,
    pub alias: Vote,
    pub boundary: Vote,
    consensus: Consensus,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct Consensus {
    pub accept: usize,
    pub close: usize,
    pub dispute: Verdict,
}

impl Default for Consensus {
    fn default() -> Self {
        Self {
            accept: 2,
            close: 2,
            dispute: Verdict::Reject,
        }
    }
}

impl Consensus {
    fn verdict(self, votes: [Verdict; 3]) -> Verdict {
        let accepted = votes.iter().filter(|&&v| v == Verdict::Accept).count();
        let near = votes.iter().filter(|&&v| v != Verdict::Reject).count();
        if accepted >= self.accept {
            Verdict::Accept
        } else if near >= self.close {
            Verdict::Close
        } else if near < 2 {
            Verdict::Reject
        } else {
            self.dispute
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum GuessVerdict {
    Panel(Panel),
    Definite(Verdict),
}

impl GuessVerdict {
    pub fn verdict(&self) -> Verdict {
        match self {
            Self::Panel(panel) => panel.verdict(),
            Self::Definite(verdict) => *verdict,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum PrimaryGuess {
    Panel(Panel),
    Definite {
        evidence: GuessEvidence,
        verdict: Verdict,
    },
}

impl PrimaryGuess {
    pub(crate) fn verdict(&self) -> Verdict {
        match self {
            Self::Panel(panel) => panel.verdict(),
            Self::Definite { verdict, .. } => *verdict,
        }
    }
}

impl Panel {
    pub fn verdict(&self) -> Verdict {
        self.consensus.verdict([
            self.identity.verdict,
            self.alias.verdict,
            self.boundary.verdict,
        ])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PropertyEvidence {
    pub candidate: Option<Scale>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct GuessEvidence {
    identity: Option<Vote>,
    alias: Option<Vote>,
    boundary: Option<Vote>,
    consensus: Consensus,
    #[serde(skip)]
    reliable: [Option<Verdict>; 3],
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ReviewVotes {
    pub identity: Verdict,
    pub alias: Verdict,
    pub boundary: Verdict,
}

#[derive(Debug)]
pub struct ReviewedGuess {
    pub primary: GuessEvidence,
    pub votes: ReviewVotes,
    result: Verdict,
    pub model: String,
}

impl ReviewedGuess {
    pub fn new(primary: GuessEvidence, votes: ReviewVotes, model: &str) -> Self {
        Self {
            result: primary.adjudicate(votes),
            primary,
            votes,
            model: model.to_owned(),
        }
    }

    pub const fn result(&self) -> Verdict {
        self.result
    }

    pub fn confirmed(&self) -> bool {
        self.primary.candidate() == Some(self.result)
    }
}

impl GuessEvidence {
    pub fn new(
        [identity, alias, boundary]: [Option<Vote>; 3],
        accept: f64,
        other_verdict: f64,
        consensus: Consensus,
    ) -> Self {
        let reliable = [identity, alias, boundary].map(|vote| {
            let vote = vote?;
            let minimum = if vote.verdict == Verdict::Accept {
                accept
            } else {
                other_verdict
            };
            (vote.confidence >= minimum).then_some(vote.verdict)
        });
        Self {
            identity,
            alias,
            boundary,
            consensus,
            reliable,
        }
    }

    pub(crate) const fn votes(&self) -> [Option<Vote>; 3] {
        [self.identity, self.alias, self.boundary]
    }

    fn panel(&self) -> Option<Panel> {
        Some(Panel {
            identity: self.identity?,
            alias: self.alias?,
            boundary: self.boundary?,
            consensus: self.consensus,
        })
    }

    pub fn certain_verdict(&self) -> Option<Verdict> {
        let lowest = self.reliable.map(|vote| vote.unwrap_or(Verdict::Reject));
        let highest = self.reliable.map(|vote| vote.unwrap_or(Verdict::Accept));
        let verdict = self.consensus.verdict(lowest);
        (verdict == self.consensus.verdict(highest)).then_some(verdict)
    }

    pub fn certain_panel(&self) -> Option<Panel> {
        let panel = self.panel()?;
        self.certain_verdict().map(|_| panel)
    }

    pub(crate) fn candidate(&self) -> Option<Verdict> {
        self.panel().map(|panel| panel.verdict())
    }

    pub(crate) fn adjudicate(&self, votes: ReviewVotes) -> Verdict {
        let choices = [votes.identity, votes.alias, votes.boundary];
        if choices == [Verdict::Accept; 3] {
            let agrees = self
                .reliable
                .iter()
                .all(|strong| strong.is_none_or(|known| known == Verdict::Accept));
            return if agrees {
                Verdict::Accept
            } else {
                Verdict::Close
            };
        }
        match self.consensus.verdict(choices) {
            Verdict::Accept => Verdict::Close,
            Verdict::Reject if votes.identity == Verdict::Accept => Verdict::Close,
            verdict => verdict,
        }
    }
}
