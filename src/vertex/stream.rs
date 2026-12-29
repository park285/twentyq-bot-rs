use serde::Deserialize;
use serde_json::Value;

use super::Error;

const MAX_WIRE: usize = 1 << 20;
const MAX_VISIBLE: usize = 32 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    #[serde(default)]
    candidates: Vec<Candidate>,
    response_id: Option<String>,
    usage_metadata: Option<super::metrics::Usage>,
    prompt_feedback: Option<Feedback>,
    model_version: Option<String>,
    error: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    #[serde(default)]
    index: u32,
    content: Option<Content>,
    finish_reason: Option<String>,
    grounding_metadata: Option<Value>,
}

#[derive(Deserialize)]
struct Content {
    #[serde(default)]
    parts: Vec<Part>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Part {
    #[serde(default)]
    text: String,
    #[serde(default)]
    thought: bool,
    #[serde(rename = "thoughtSignature")]
    _signature: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Feedback {
    block_reason: Option<String>,
}
#[derive(Default)]
pub(super) struct Stream {
    wire: usize,
    line: Vec<u8>,
    event: String,
    text: String,
    id: Option<String>,
    stopped: bool,
    pub usage: Option<super::metrics::Usage>,
}

impl Stream {
    pub fn feed(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > MAX_WIRE - self.wire {
            return Err(Error::TooLarge);
        }
        self.wire += bytes.len();
        for &byte in bytes {
            if byte == b'\n' {
                self.line()?;
                self.line.clear();
            } else {
                self.line.push(byte);
            }
        }
        Ok(())
    }

    fn line(&mut self) -> Result<(), Error> {
        let line = std::str::from_utf8(&self.line)
            .map_err(|_| Error::InvalidStream)?
            .trim_suffix('\r');
        if line.is_empty() {
            if !self.event.is_empty() {
                let event = jsonv::from_str(&self.event).map_err(|_| Error::InvalidStream)?;
                self.push(&event)?;
                self.event.clear();
            }
        } else if let Some(data) = line.strip_prefix("data:") {
            if !self.event.is_empty() {
                self.event.push('\n');
            }
            self.event.push_str(data.trim_prefix(' '));
        } else if !line.starts_with(':') {
            return Err(Error::InvalidStream);
        }
        Ok(())
    }

    fn push(&mut self, event: &Event) -> Result<(), Error> {
        if let Some(id) = &event.response_id
            && !id.is_empty()
        {
            if self.id.as_ref().is_some_and(|old| old != id) {
                return Err(Error::InvalidStream);
            }
            self.id = Some(id.clone());
        }
        if let Some(usage) = event.usage_metadata {
            self.usage = Some(usage);
        }
        if event.error.is_some() {
            return Err(Error::InvalidStream);
        }
        if event.prompt_feedback.as_ref().is_some_and(|feedback| {
            feedback
                .block_reason
                .as_deref()
                .is_some_and(|v| !matches!(v, "" | "BLOCK_REASON_UNSPECIFIED"))
        }) {
            return Err(Error::Blocked);
        }
        let candidate = match event.candidates.as_slice() {
            [] if event.usage_metadata.is_some()
                || event.prompt_feedback.is_some()
                || event.response_id.is_some()
                || event.model_version.is_some() =>
            {
                return Ok(());
            }
            [candidate] if !self.stopped && candidate.index == 0 => candidate,
            _ => return Err(Error::InvalidStream),
        };
        if candidate.grounding_metadata.is_some() {
            return Err(Error::InvalidStream);
        }
        match candidate.finish_reason.as_deref() {
            Some("STOP") => self.stopped = true,
            None | Some("" | "FINISH_REASON_UNSPECIFIED") => (),
            Some("SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII") => {
                return Err(Error::Blocked);
            }
            Some("MAX_TOKENS") => return Err(Error::Truncated),
            _ => return Err(Error::InvalidStream),
        }
        if let Some(content) = &candidate.content {
            self.append(content)?;
        }
        Ok(())
    }

    fn append(&mut self, content: &Content) -> Result<(), Error> {
        for part in content.parts.iter().filter(|part| !part.thought) {
            if part.text.len() > MAX_VISIBLE - self.text.len() {
                return Err(Error::TooLarge);
            }
            self.text.push_str(&part.text);
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<String, Error> {
        if !self.line.is_empty()
            || !self.event.is_empty()
            || !self.stopped
            || self.text.trim().is_empty()
        {
            return Err(Error::InvalidStream);
        }
        Ok(std::mem::take(&mut self.text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(value: &Value) -> String {
        format!("data: {value}\r\n\r\n")
    }

    #[test]
    fn handles_split_utf8_and_only_releases_visible_output_after_stop() {
        let first = event(
            &json!({"responseId":"id1","candidates":[{"content":{"parts":[{"text":"private","thought":true},{"text":"{\"문"}]}}]}),
        );
        let second = event(
            &json!({"responseId":"id1","candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"장\":1}"}]}}]}),
        );
        let mut stream = Stream::default();
        for byte in first.bytes().chain(second.bytes()) {
            stream.feed(&[byte]).unwrap();
        }
        assert_eq!(stream.finish().unwrap(), "{\"문장\":1}");
    }

    #[test]
    fn rejects_truncation_changed_identity_tool_blocks_and_size_overflow() {
        let content = event(
            &json!({"responseId":"id1","candidates":[{"content":{"parts":[{"text":"{}"}]}}]}),
        );
        for last in [
            json!({"responseId":"id2","candidates":[{"finishReason":"STOP"}]}),
            json!({"candidates":[{"finishReason":"MAX_TOKENS"}]}),
            json!({"candidates":[{"content":{"parts":[{"functionCall":{}}]},"finishReason":"STOP"}]}),
            json!({"candidates":[{"content":{"parts":[{"text":"a".repeat(MAX_VISIBLE)}]},"finishReason":"STOP"}]}),
            json!({"candidates":[{"groundingMetadata":{"searchEntryPoint":{}},"finishReason":"STOP"}]}),
            json!({"promptFeedback":{"blockReason":"SAFETY"}}),
        ] {
            let mut stream = Stream::default();
            stream.feed(content.as_bytes()).unwrap();
            assert!(stream.feed(event(&last).as_bytes()).is_err());
        }
        let mut stream = Stream::default();
        stream.feed(content.as_bytes()).unwrap();
        assert!(stream.finish().is_err());
        let mut stream = Stream::default();
        stream.feed(content.as_bytes()).unwrap();
        stream
            .feed(event(&json!({"candidates":[{"finishReason":"STOP"}]})).as_bytes())
            .unwrap();
        assert_eq!(stream.finish().unwrap(), "{}");
    }

    #[test]
    fn a_final_chunk_may_carry_content_without_parts() {
        let mut stream = Stream::default();
        for value in [
            json!({"candidates":[{"content":{"role":"model","parts":[{"text":"{}"}]}}]}),
            json!({"candidates":[{"content":{"role":"model"},"finishReason":"STOP"}]}),
        ] {
            stream.feed(event(&value).as_bytes()).unwrap();
        }
        assert_eq!(stream.finish().unwrap(), "{}");
    }

    #[test]
    fn cumulative_usage_counts_only_the_latest_observation_per_request() {
        let totals = super::super::metrics::Totals::default();
        totals.start();
        totals.record(None);
        totals.start();
        let mut stream = Stream::default();
        for total in [20, 42] {
            let usage = json!({"usageMetadata":{"promptTokenCount":15,"cachedContentTokenCount":3,"candidatesTokenCount":7,"thoughtsTokenCount":20,"totalTokenCount":total}});
            stream.feed(event(&usage).as_bytes()).unwrap();
        }
        totals.record(stream.usage);
        let mut metrics = String::new();
        totals.render(&mut metrics, "vertex").unwrap();
        for line in [
            "requests_total 2",
            "observed_usage_total 1",
            "input_tokens_total 15",
            "cached_tokens_total 3",
            "output_tokens_total 7",
            "reasoning_tokens_total 20",
            "tokens_total 42",
        ] {
            assert!(
                metrics
                    .lines()
                    .any(|v| v == format!("twentyq_vertex_{line}"))
            );
        }
    }
}
