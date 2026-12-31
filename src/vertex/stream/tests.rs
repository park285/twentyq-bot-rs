use super::*;
use serde_json::json;

fn event(value: &Value) -> String {
    format!("data: {value}\r\n\r\n")
}

#[test]
fn events_with_empty_data_are_skipped() {
    let answer =
        event(&json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"ok"}]}}]}));
    let mut stream = Stream::default();
    for part in ["data:\n\n", &answer, "data: \r\n\r\n"] {
        stream.feed(part.as_bytes()).unwrap();
    }
    assert_eq!(stream.finish().unwrap(), "ok");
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
    let content =
        event(&json!({"responseId":"id1","candidates":[{"content":{"parts":[{"text":"{}"}]}}]}));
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
fn google_token_counters_saturate_independently() {
    let totals = super::super::metrics::Totals::default();
    for total in [u64::MAX, 1] {
        let mut stream = Stream::default();
        let usage = json!({"usageMetadata":{"promptTokenCount":7,"totalTokenCount":total}});
        stream.feed(event(&usage).as_bytes()).unwrap();
        totals.record(stream.usage);
    }
    let mut text = String::new();
    totals.render(&mut text, "vertex").unwrap();
    assert!(text.contains("twentyq_vertex_tokens_total 18446744073709551615\n"));
    assert!(text.contains("twentyq_vertex_input_tokens_total 14\n"));
    assert!(text.contains("twentyq_vertex_observed_usage_total 2\n"));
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
