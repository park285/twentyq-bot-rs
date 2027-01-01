use envutil::Env;
use serde::Serialize;

use super::error::Error;
use crate::game::Verdict;
use crate::game::judgment::Consensus;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Thresholds {
    pub(super) scope: f64,
    pub(super) answer: f64,
    pub(super) accept: f64,
    pub(super) other_verdict: f64,
    pub(super) consensus: Consensus,
}

impl Thresholds {
    pub fn new(scope: f64, answer: f64, accept: f64, other_verdict: f64) -> Result<Self, Error> {
        if [scope, answer, accept, other_verdict]
            .into_iter()
            .all(|p| p > 0.0 && p <= 1.0)
        {
            Ok(Self {
                scope,
                answer,
                accept,
                other_verdict,
                consensus: Consensus::default(),
            })
        } else {
            Err(Error::Threshold)
        }
    }

    pub fn from_env(env: &Env) -> Result<Self, Error> {
        let required = |name| env.parse::<f64>(name)?.ok_or(Error::Threshold);
        Self::new(
            required("TWENTYQ_DECISION_SCOPE_MIN")?,
            required("TWENTYQ_DECISION_ANSWER_MIN")?,
            required("TWENTYQ_DECISION_ACCEPT_MIN")?,
            required("TWENTYQ_DECISION_VERDICT_MIN")?,
        )?
        .with_consensus_from_env(env)
    }

    pub fn with_consensus_from_env(mut self, env: &Env) -> Result<Self, Error> {
        self.consensus = Consensus::load(env)?;
        Ok(self)
    }
}

impl Consensus {
    pub(super) fn load(env: &Env) -> Result<Self, Error> {
        let accept = env.parse_or("TWENTYQ_LLM_VERIFY_ACCEPT_THRESHOLD", 2usize)?;
        let close = env.parse_or("TWENTYQ_LLM_VERIFY_CLOSE_THRESHOLD", 2usize)?;
        if !env
            .bool("TWENTYQ_LLM_VERIFY_CONSENSUS_ENABLED")?
            .unwrap_or(true)
            || env.parse_or("TWENTYQ_LLM_VERIFY_JUDGE_COUNT", 3usize)? != 3
            || !(1..=3).contains(&accept)
            || !(1..=3).contains(&close)
        {
            return Err(Error::Consensus);
        }
        let dispute = match env
            .get("TWENTYQ_LLM_VERIFY_DISPUTE_POLICY")
            .unwrap_or("REJECT")
            .trim()
            .to_ascii_uppercase()
            .as_str()
        {
            "REJECT" => Verdict::Reject,
            "CLOSE" => Verdict::Close,
            _ => return Err(Error::Consensus),
        };
        Ok(Self {
            accept,
            close,
            dispute,
        })
    }
}
