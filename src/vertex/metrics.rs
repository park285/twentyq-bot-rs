use serde::Deserialize;
use std::fmt::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Default, Clone, Copy, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Usage {
    #[serde(rename = "promptTokenCount")]
    input: u64,
    #[serde(rename = "cachedContentTokenCount")]
    cached: u64,
    #[serde(rename = "candidatesTokenCount")]
    output: u64,
    #[serde(rename = "thoughtsTokenCount")]
    reasoning: u64,
    #[serde(rename = "totalTokenCount")]
    total: u64,
}

#[derive(Default)]
pub(super) struct Totals {
    requests: AtomicU64,
    observed: AtomicU64,
    input: AtomicU64,
    cached: AtomicU64,
    output: AtomicU64,
    reasoning: AtomicU64,
    total: AtomicU64,
}

impl Totals {
    pub fn start(&self) {
        self.requests.fetch_add(1, Relaxed);
    }

    pub fn record(&self, usage: Option<Usage>) {
        if let Some(usage) = usage {
            self.observed.fetch_add(1, Relaxed);
            self.input.fetch_add(usage.input, Relaxed);
            self.cached.fetch_add(usage.cached, Relaxed);
            self.output.fetch_add(usage.output, Relaxed);
            self.reasoning.fetch_add(usage.reasoning, Relaxed);
            self.total.fetch_add(usage.total, Relaxed);
        }
    }

    pub fn render(&self, text: &mut String, provider: &str) -> fmt::Result {
        for (name, counter) in [
            ("requests", &self.requests),
            ("observed_usage", &self.observed),
            ("input_tokens", &self.input),
            ("cached_tokens", &self.cached),
            ("output_tokens", &self.output),
            ("reasoning_tokens", &self.reasoning),
            ("tokens", &self.total),
        ] {
            writeln!(
                text,
                "twentyq_{provider}_{name}_total {}",
                counter.load(Relaxed)
            )?;
        }
        Ok(())
    }

    pub fn render_prefixed(&self, text: &mut String, prefix: &str) -> fmt::Result {
        for (name, counter) in [
            ("requests", &self.requests),
            ("observed_usage", &self.observed),
            ("input_tokens", &self.input),
            ("cached_tokens", &self.cached),
            ("output_tokens", &self.output),
            ("reasoning_tokens", &self.reasoning),
            ("tokens", &self.total),
        ] {
            writeln!(text, "{prefix}_{name}_total {}", counter.load(Relaxed))?;
        }
        Ok(())
    }
}
