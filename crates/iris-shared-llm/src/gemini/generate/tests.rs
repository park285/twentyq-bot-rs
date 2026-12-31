use std::assert_matches;

use super::{Chunk, TokenCount, UsageMetadata};
use crate::gemini::{ApiError, DecodeError};
use crate::sse::{Decoder, Limits};

fn stream(body: &[u8]) -> Decoder {
    let mut decoder = Decoder::new(Limits {
        event_bytes: 1 << 10,
        stream_bytes: 1 << 10,
    });
    decoder.feed(body).expect("within limits");
    decoder.finish();
    decoder
}

fn from_stream(body: &[u8]) -> Result<Option<Chunk>, DecodeError> {
    let mut decoder = stream(body);
    Chunk::from_event(decoder.next_event().expect("limits").expect("event"))
}

fn usage(json: &str) -> UsageMetadata {
    serde_json::from_str(json).expect("usage")
}

#[test]
fn null_fields_read_as_absent() {
    let raw = br#"{
        "candidates":[null,{"content":{"parts":[null,{"text":null,"thought":null},{"text":"a"}]},"finishReason":null}],
        "modelVersion":null,"promptFeedback":null,"usageMetadata":{"promptTokenCount":null},"error":null,"later":1
    }"#;
    let chunk = Chunk::from_json(raw).expect("chunk").expect("object");
    let [None, Some(candidate)] = chunk.candidates.as_slice() else {
        panic!("unexpected candidates: {:?}", chunk.candidates);
    };
    assert_eq!(candidate.finish_reason, "");
    let content = candidate.content.as_ref().expect("content");
    let texts: Vec<&str> = content
        .parts
        .iter()
        .flatten()
        .map(|part| part.text.as_str())
        .collect();
    assert_eq!(texts, ["", "a"]);
    assert_eq!(
        chunk.usage_metadata.expect("usage").prompt_token_count,
        None
    );
}

#[test]
fn a_reported_error_replaces_the_chunk() {
    let busy = ApiError {
        code: 503,
        message: "busy".to_owned(),
        status: "UNAVAILABLE".to_owned(),
    };
    let body = br#"{"candidates":[],"error":{"code":503,"message":"busy","status":"UNAVAILABLE","details":7}}"#;
    assert_eq!(
        Chunk::from_json(body).err(),
        Some(DecodeError::Api(busy.clone()))
    );
    assert_eq!(from_stream(body).err(), Some(DecodeError::Api(busy)));
}

#[test]
fn malformed_chunks_are_told_apart() {
    for (body, expected) in [
        (&b"{"[..], DecodeError::Syntax),
        (b"{} trailing", DecodeError::Syntax),
        (b"[]", DecodeError::Shape),
        (br#"{"candidates":{}}"#, DecodeError::Shape),
        (br#"{"error":"busy"}"#, DecodeError::Shape),
        (br#"{"error":[503,"busy"]}"#, DecodeError::Shape),
        (
            br#"{"usageMetadata":{"promptTokenCount":1.5}}"#,
            DecodeError::Shape,
        ),
    ] {
        assert_eq!(
            Chunk::from_json(body).err(),
            Some(expected),
            "{}",
            String::from_utf8_lossy(body)
        );
    }
    assert_eq!(from_stream(b"<html>").err(), Some(DecodeError::Field));
    assert_eq!(
        from_stream(b"data:\nunknown: x\n\n").err(),
        Some(DecodeError::Field)
    );
    for body in [&b"data: {"[..], b"data:  \n\n", b"data:\ndata:\n\n"] {
        assert_eq!(from_stream(body).err(), Some(DecodeError::Syntax));
    }
    assert_eq!(from_stream(b"data: []\n\n").err(), Some(DecodeError::Shape));
    assert_eq!(Chunk::from_json(b"").err(), Some(DecodeError::Syntax));
}

#[test]
fn whitespace_data_is_a_syntax_error_even_before_a_valid_chunk() {
    let body = b"data: \r\r\n\r\ndata: {\"modelVersion\":\"ok\"}\n\n";
    for split in 0..=body.len() {
        let mut decoder = Decoder::new(Limits {
            event_bytes: 64,
            stream_bytes: body.len(),
        });
        let mut results = Vec::new();
        for bytes in [&body[..split], &body[split..]] {
            decoder.feed(bytes).unwrap();
            while let Some(event) = decoder.next_event().unwrap() {
                results.push(Chunk::from_event(event).map(|chunk| chunk.map(|c| c.model_version)));
            }
        }
        assert_eq!(
            results,
            [Err(DecodeError::Syntax), Ok(Some("ok".to_owned()))],
            "split {split}"
        );
    }
}

#[test]
fn empty_data_does_not_interrupt_a_stream() {
    let body = b"data:\n\n: ping\n\ndata: {\"modelVersion\":\"ok\"}\n\ndata: \r\n\r\n";
    let mut decoder = stream(body);
    for (data, expected) in [
        (Some(""), None),
        (None, None),
        (Some(r#"{"modelVersion":"ok"}"#), Some("ok")),
        (Some(""), None),
    ] {
        let event = decoder.next_event().expect("limits").expect("event");
        assert_eq!(
            event.data().expect("known fields").as_deref(),
            data.map(str::as_bytes)
        );
        let chunk = Chunk::from_event(event).expect("valid event");
        let model = chunk.map(|chunk| chunk.model_version);
        assert_eq!(model.as_deref(), expected);
    }
    assert!(decoder.next_event().expect("limits").is_none());
}

#[test]
fn blocks_without_an_object_carry_no_chunk() {
    for body in [
        &b": ping\n\n"[..],
        b"event: done\n\n",
        b"data: null\n\n",
        b"data:\n\n",
    ] {
        assert_matches!(from_stream(body), Ok(None), "{}", body.escape_ascii());
    }
}

#[test]
fn token_counts_accept_whole_floats_inside_int32() {
    for (raw, expected) in [
        ("12", Some(12)),
        ("12.0", Some(12)),
        ("-2147483648.0", Some(i32::MIN)),
        ("2147483647", Some(i32::MAX)),
        ("2147483648", None),
        ("2147483648.0", None),
        ("12.5", None),
        ("1e300", None),
        ("\"12\"", None),
    ] {
        let body = format!(r#"{{"totalTokens":{raw}}}"#);
        let count = TokenCount::from_json(body.as_bytes())
            .ok()
            .flatten()
            .map(|count| count.total_tokens);
        assert_eq!(count, expected, "{raw}");
    }
}

#[test]
fn later_counts_replace_earlier_ones_and_drop_a_stale_total() {
    let mut merged =
        usage(r#"{"promptTokenCount":10,"candidatesTokenCount":1,"totalTokenCount":11}"#);
    merged.merge_counts(&usage(
        r#"{"candidatesTokenCount":5,"thoughtsTokenCount":2}"#,
    ));
    assert_eq!(merged.component_total(), 17);
    assert_eq!(merged.total_token_count, None);
    assert!(merged.usage().reported());

    let mut kept = usage(r#"{"promptTokenCount":10,"totalTokenCount":30}"#);
    kept.merge_counts(&usage(r#"{"candidatesTokenCount":5}"#));
    assert_eq!(kept.total_token_count, Some(30));
    assert!(!usage(r#"{"promptTokenCount":10}"#).usage().reported());
}

#[test]
fn normalized_counts_preserve_zero_missing_and_separate_thinking() {
    let metadata = usage(
        r#"{"promptTokenCount":0,"candidatesTokenCount":3,"thoughtsTokenCount":9,"cachedContentTokenCount":0}"#,
    );
    let counts = metadata.usage();
    assert!(counts.reported());
    assert_eq!(counts.input, Some(0));
    assert_eq!(counts.output, Some(3));
    assert_eq!(counts.reasoning_output, Some(9));
    assert_eq!(counts.cached_input, Some(0));
    assert_eq!(counts.total, None);
    assert_eq!(metadata.component_total(), 12);
}
