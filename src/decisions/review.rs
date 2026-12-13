use serde::Serialize;

use super::{Consensus, Panel, Scale, Thresholds, Verdict, Vote};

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
    pub result: Verdict,
    pub model: String,
}

impl GuessEvidence {
    pub(super) fn new(
        identity: Option<Vote>,
        alias: Option<Vote>,
        boundary: Option<Vote>,
        thresholds: Thresholds,
    ) -> Self {
        let reliable = [identity, alias, boundary].map(|vote| {
            let vote = vote?;
            let minimum = if vote.verdict == Verdict::Accept {
                thresholds.accept
            } else {
                thresholds.other_verdict
            };
            (vote.confidence >= minimum).then_some(vote.verdict)
        });
        Self {
            identity,
            alias,
            boundary,
            consensus: thresholds.consensus,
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

    pub(super) fn certain_verdict(&self) -> Option<Verdict> {
        let lowest = self.reliable.map(|vote| vote.unwrap_or(Verdict::Reject));
        let highest = self.reliable.map(|vote| vote.unwrap_or(Verdict::Accept));
        let verdict = self.consensus.verdict(lowest);
        (verdict == self.consensus.verdict(highest)).then_some(verdict)
    }

    pub(super) fn certain_panel(&self) -> Option<Panel> {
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
