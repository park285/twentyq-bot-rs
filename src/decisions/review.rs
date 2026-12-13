use serde::Serialize;

use super::{Consensus, Panel, Scale, Thresholds, Verdict, Vote};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PropertyEvidence {
    pub candidate: Option<Scale>,
    pub certain: bool,
}

impl PropertyEvidence {
    pub(crate) fn permits(self, answer: Scale) -> bool {
        !self.certain || self.candidate.is_none_or(|known| known == answer)
    }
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

    pub(super) fn review_possible(&self) -> bool {
        use Verdict::{Accept, Close, Reject};
        [
            [Accept, Accept, Accept],
            [Reject, Close, Close],
            [Accept, Close, Close],
            [Reject, Reject, Reject],
            [Reject, Reject, Close],
            [Reject, Close, Reject],
        ]
        .into_iter()
        .any(|[identity, alias, boundary]| {
            self.adjudicate(ReviewVotes {
                identity,
                alias,
                boundary,
            })
            .is_some()
        })
    }

    pub(crate) fn candidate(&self) -> Option<Verdict> {
        self.panel().map(|panel| panel.verdict())
    }

    pub(crate) fn adjudicate(&self, votes: ReviewVotes) -> Option<Verdict> {
        let choices = [votes.identity, votes.alias, votes.boundary];
        let result = self.consensus.verdict(choices);
        let coherent = match result {
            Verdict::Accept => choices == [Verdict::Accept; 3],
            Verdict::Close => matches!(
                choices,
                [
                    Verdict::Reject | Verdict::Accept,
                    Verdict::Close,
                    Verdict::Close
                ]
            ),
            Verdict::Reject => matches!(
                choices,
                [
                    Verdict::Reject,
                    Verdict::Reject | Verdict::Close,
                    Verdict::Reject
                ] | [Verdict::Reject, Verdict::Reject, Verdict::Close]
            ),
        };
        let supported = self
            .reliable
            .iter()
            .zip(choices)
            .all(|(strong, choice)| strong.is_none_or(|known| known == choice));
        (coherent && supported).then_some(result)
    }
}
