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

fn add_tokens(counter: &AtomicU64, tokens: u64) {
    if tokens != 0 {
        counter.update(Relaxed, Relaxed, |count| count.saturating_add(tokens));
    }
}

impl Totals {
    pub fn start(&self) {
        self.requests.fetch_add(1, Relaxed);
    }

    pub fn record(&self, usage: Option<Usage>) {
        if let Some(usage) = usage {
            self.observed.fetch_add(1, Relaxed);
            add_tokens(&self.input, usage.input);
            add_tokens(&self.cached, usage.cached);
            add_tokens(&self.output, usage.output);
            add_tokens(&self.reasoning, usage.reasoning);
            add_tokens(&self.total, usage.total);
        }
    }

    pub(super) fn record_external(&self, usage: llm::Usage) {
        if usage.reported() {
            self.observed.fetch_add(1, Relaxed);
        }
        for (counter, value) in [
            (&self.input, usage.input),
            (&self.cached, usage.cached_input),
            (&self.output, usage.output),
            (&self.reasoning, usage.reasoning_output),
            (&self.total, usage.total),
        ] {
            if let Some(tokens) = value.and_then(|count| u64::try_from(count).ok()) {
                add_tokens(counter, tokens);
            }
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
