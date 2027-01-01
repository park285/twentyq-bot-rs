use std::fmt::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{
    error::Error,
    evaluation::{Assessment, Evaluation},
};

#[derive(Default)]
pub(super) struct Totals {
    pub calls: AtomicU64,
    judged: AtomicU64,
    blocked: AtomicU64,
    uncertain: AtomicU64,
    invalid: AtomicU64,
    research: AtomicU64,
    provider_failures: AtomicU64,
    timeouts: AtomicU64,
    quota: AtomicU64,
    malformed: AtomicU64,
    with_usage: AtomicU64,
    tokens: AtomicU64,
}

impl Totals {
    pub fn observe<T>(&self, result: &Result<Evaluation<T>, Error>) {
        let counter = match result {
            Ok(evaluation) => {
                if let Some(usage) = evaluation.usage {
                    self.with_usage.fetch_add(1, Relaxed);
                    self.tokens.fetch_add(usage.total_input_tokens, Relaxed);
                }
                match evaluation.result {
                    Assessment::Judged(_) => &self.judged,
                    Assessment::PolicyViolation => &self.blocked,
                    Assessment::Abstained => &self.uncertain,
                    Assessment::Invalid => &self.invalid,
                    Assessment::ResearchRequired => &self.research,
                }
            }
            Err(Error::Blocked) => &self.blocked,
            Err(Error::Timeout) => &self.timeouts,
            Err(Error::Http(reqwest::StatusCode::TOO_MANY_REQUESTS)) => &self.quota,
            Err(Error::InvalidResponse | Error::TooLarge) => &self.malformed,
            Err(_) => &self.provider_failures,
        };
        counter.fetch_add(1, Relaxed);
    }

    pub fn render(&self, text: &mut String) -> fmt::Result {
        writeln!(
            text,
            "twentyq_decisions_requests_total {}",
            self.calls.load(Relaxed)
        )?;
        writeln!(
            text,
            "twentyq_decisions_observed_usage_total {}",
            self.with_usage.load(Relaxed)
        )?;
        writeln!(
            text,
            "twentyq_decisions_input_tokens_total {}",
            self.tokens.load(Relaxed)
        )?;
        for (name, value) in [
            ("judged", &self.judged),
            ("blocked", &self.blocked),
            ("abstained", &self.uncertain),
            ("invalid", &self.invalid),
            ("research_required", &self.research),
            ("unavailable", &self.provider_failures),
            ("timeout", &self.timeouts),
            ("quota", &self.quota),
            ("malformed", &self.malformed),
        ] {
            writeln!(
                text,
                "twentyq_decisions_results_total{{outcome=\"{name}\"}} {}",
                value.load(Relaxed)
            )?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct HintTotals {
    pub calls: AtomicU64,
    with_usage: AtomicU64,
    tokens: AtomicU64,
}

impl HintTotals {
    pub fn observe<T>(&self, result: &Result<Evaluation<T>, Error>) {
        if let Ok(evaluation) = result
            && let Some(usage) = evaluation.usage
        {
            self.with_usage.fetch_add(1, Relaxed);
            self.tokens.fetch_add(usage.total_input_tokens, Relaxed);
        }
    }

    pub fn render(&self, text: &mut String) -> fmt::Result {
        writeln!(
            text,
            "twentyq_hint_decisions_requests_total {}",
            self.calls.load(Relaxed)
        )?;
        writeln!(
            text,
            "twentyq_hint_decisions_observed_usage_total {}",
            self.with_usage.load(Relaxed)
        )?;
        writeln!(
            text,
            "twentyq_hint_decisions_input_tokens_total {}",
            self.tokens.load(Relaxed)
        )
    }
}
