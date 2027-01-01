use serde_json::{Value, json};

use super::{Error, Message, decode_event, structured_request, structured_response};
use crate::sse::named::Event;
use crate::{ErrorKind, Usage};

#[test]
fn structured_format_closes_objects_and_preserves_nullable_requirements() {
    let schema = json!({
        "type": "object", "required": ["place_kind"],
        "properties": {"place_kind": {"type": ["string", "null"], "maxLength": 12}}
    });
    let body = structured_request("model", "rules", "question", schema, 123).expect("request");
    assert_eq!(body["max_tokens"], 123);
    assert_eq!(
        body["messages"],
        json!([{"role":"user", "content":"question"}])
    );
    assert_eq!(body["system"], "rules");
    assert_eq!(body["stream"], false);
    assert!(body.get("tools").is_none());
    assert_eq!(
        body["output_config"]["format"],
        json!({
            "type": "json_schema", "schema": {
                "type": "object", "additionalProperties": false, "required": ["place_kind"],
                "properties": {"place_kind": {"anyOf": [
                    {"type": "string", "description": "{maxLength: 12}"}, {"type": "null"}
                ]}}
            }
        })
    );
    for schema in [Value::Null, json!({}), json!({"description":"only"})] {
        assert_eq!(
            structured_request("model", "rules", "question", schema, 123),
            Err(Error::InvalidRequest)
        );
    }
}

#[test]
fn schema_unions_never_rewrite_instance_values_or_property_names() {
    let literal = json!({"type": ["string", "null"], "properties": {"id": {"type": ["integer"]}}});
    let schema = json!({
        "type": "object",
        "$defs": { "type": {"type": ["number", "null"]} },
        "properties": {
            "type": {"const": literal},
            "enum": {"enum": [literal]},
            "nullable": {"type": "array", "items": {"type": ["integer", "null"]}}
        },
        "default": literal, "examples": [literal]
    });
    let converted = super::type_unions_to_any_of(&schema);
    assert_eq!(converted["default"], literal);
    assert_eq!(converted["examples"][0], literal);
    let body = structured_request("model", "rules", "question", schema, 123).expect("request");
    let sent = &body["output_config"]["format"]["schema"];
    assert_eq!(sent["properties"]["type"]["const"], literal);
    assert_eq!(sent["properties"]["enum"]["enum"][0], literal);
    assert_eq!(
        sent["$defs"]["type"]["anyOf"],
        json!([{"type":"number"},{"type":"null"}])
    );
    assert_eq!(
        sent["properties"]["nullable"]["items"]["anyOf"],
        json!([{"type":"integer"},{"type":"null"}])
    );
}

#[test]
fn only_visible_text_is_joined_and_raw_totals_remain_absent() {
    let raw = br#"{
        "type":"message","role":"assistant","stop_reason":"end_turn",
        "content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":"{"},{"type":"text","text":"}"}],
        "usage":{"input_tokens":7,"output_tokens":4,"cache_read_input_tokens":3,"cache_creation_input_tokens":1,
                 "output_tokens_details":{"thinking_tokens":2}}
    }"#;
    let (text, usage) = structured_response(raw).expect("structured message");
    assert_eq!(text, "{}");
    assert_eq!(
        usage,
        Usage {
            input: Some(11),
            output: Some(4),
            cached_input: Some(3),
            cache_write: Some(1),
            reasoning_output: Some(2),
            ..Usage::default()
        }
    );
}

#[test]
fn nullable_usage_preserves_zero_and_missing_counts() {
    let raw = br#"{
        "stop_reason":"end_turn","content":[{"type":"text","text":"{}"}],
        "usage":{"input_tokens":0,"cache_read_input_tokens":null,
                 "cache_creation_input_tokens":null,"output_tokens_details":null}
    }"#;
    let (_, usage) = structured_response(raw).expect("nullable fields");
    assert_eq!(
        usage,
        Usage {
            input: Some(0),
            ..Usage::default()
        }
    );
    let raw = br#"{
        "stop_reason":"end_turn","content":[{"type":"text","text":"{}"}],
        "usage":{"output_tokens":0,"cache_read_input_tokens":0,
                 "cache_creation_input_tokens":0,"output_tokens_details":{"thinking_tokens":0}}
    }"#;
    let (_, usage) = structured_response(raw).expect("zero counts");
    assert_eq!(
        usage,
        Usage {
            output: Some(0),
            cached_input: Some(0),
            cache_write: Some(0),
            reasoning_output: Some(0),
            ..Usage::default()
        }
    );
}

#[test]
fn exact_maximum_input_includes_both_cache_counts() {
    let body = json!({
        "stop_reason":"end_turn","content":[{"type":"text","text":"ok"}],
        "usage":{"input_tokens":i64::MAX - 3,"cache_read_input_tokens":1,
                 "cache_creation_input_tokens":2}
    });
    let (_, usage) = structured_response(body.to_string().as_bytes()).unwrap();
    assert_eq!(usage.input, Some(i64::MAX));
    assert_eq!(usage.cached_input, Some(1));
    assert_eq!(usage.cache_write, Some(2));
}

#[test]
fn missing_or_malformed_usage_is_not_observed() {
    for raw in [
        r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"ok"}]}"#,
        r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"ok"}],"usage":{}}"#,
    ] {
        let mut observed = None;
        let result = super::structured_response_with_usage(raw.as_bytes(), |u| observed = Some(u));
        assert_eq!(result.as_deref(), Ok("ok"));
        assert_eq!(observed, None);
    }
    for usage in [
        Value::Null,
        json!({"input_tokens":null}),
        json!({"output_tokens":null}),
        json!({"input_tokens":2,"cache_read_input_tokens":-1}),
        json!({"input_tokens":2,"cache_creation_input_tokens":"3"}),
        json!({"input_tokens":i64::MAX,"cache_read_input_tokens":1}),
        json!({"input_tokens":i64::MAX,"cache_creation_input_tokens":1}),
        json!({"input_tokens":i64::MAX - 1,"cache_read_input_tokens":1,"cache_creation_input_tokens":1}),
        json!({"cache_read_input_tokens":i64::MAX,"cache_creation_input_tokens":1}),
        json!({"input_tokens":2,"output_tokens_details":[]}),
        json!({"input_tokens":2,"output_tokens_details":{"thinking_tokens":null}}),
        json!({"input_tokens":2,"output_tokens_details":{"thinking_tokens":1.5}}),
    ] {
        let body = json!({
            "stop_reason":"end_turn","content":[{"type":"text","text":"ok"}],"usage":usage
        });
        let mut observed = None;
        let result = super::structured_response_with_usage(body.to_string().as_bytes(), |u| {
            observed = Some(u);
        });
        assert_eq!(result, Err(Error::InvalidResponse));
        assert_eq!(observed, None);
    }
}

#[test]
fn usage_survives_terminal_and_visible_text_errors() {
    for (reason, content, error) in [
        (json!("refusal"), json!([]), Error::Refused),
        (json!("blocked"), json!([]), Error::Refused),
        (json!("max_tokens"), json!([]), Error::Limit),
        (json!("pause_turn"), json!([]), Error::Incomplete),
        (Value::Null, json!([]), Error::Incomplete),
        (json!("end_turn"), json!([]), Error::EmptyText),
        (
            json!("end_turn"),
            json!([{"type":"text","text":"{}"},{"type":"text","text":false}]),
            Error::InvalidResponse,
        ),
    ] {
        let body = json!({
            "stop_reason":reason,"content":content,"usage":{"output_tokens":0}
        });
        let mut observed = None;
        let result = super::structured_response_with_usage(body.to_string().as_bytes(), |u| {
            observed = Some(u);
        });
        assert_eq!(result, Err(error));
        assert_eq!(
            observed,
            Some(Usage {
                output: Some(0),
                ..Usage::default()
            })
        );
    }
}

#[test]
fn partial_text_cannot_override_a_nonterminal_stop_or_refusal() {
    for (reason, kind) in [
        ("max_tokens", ErrorKind::Limit),
        ("model_context_window_exceeded", ErrorKind::Limit),
        ("refusal", ErrorKind::Refused),
        ("blocked", ErrorKind::Refused),
        ("pause_turn", ErrorKind::Incomplete),
        ("tool_use", ErrorKind::Incomplete),
        ("stop_sequence", ErrorKind::Incomplete),
    ] {
        let body = json!({"stop_reason":reason,"content":[{"type":"text","text":"{}"}]});
        let error = structured_response(body.to_string().as_bytes()).expect_err("nonterminal");
        assert_eq!(error.kind(), kind);
    }
    assert_eq!(
        structured_response(br#"{"type":"error","error":{"message":"private"}}"#),
        Err(Error::Provider)
    );
    assert_eq!(
        structured_response(
            br#"{"stop_reason":"pause_turn","content":[{"type":"server_tool_use"}]}"#
        ),
        Err(Error::Incomplete)
    );
    assert_eq!(
        structured_response(br#"{"stop_reason":"end_turn","content":[{"type":"refusal"}]}"#),
        Err(Error::Refused)
    );
}

#[test]
fn malformed_or_mixed_messages_are_not_structured_answers() {
    for body in [
        r#"{"stop_reason":"end_turn","content":["#,
        r#"{"stop_reason":"end_turn","stop_reason":"end_turn","content":[{"type":"text","text":"{}"}]}"#,
        r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"  "}]}"#,
        r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"{}"},null]}"#,
        r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"{}"},{"type":"tool_use"}]}"#,
        r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"{}"}],"usage":{"input_tokens":-1}}"#,
        r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"{}"}],"usage":{"output_tokens":"2"}}"#,
    ] {
        assert_eq!(
            structured_response(body.as_bytes())
                .expect_err("invalid message")
                .kind(),
            ErrorKind::InvalidResponse
        );
    }
}

#[test]
fn deltas_replace_counts_without_erasing_omitted_fields() {
    let mut message = Message::default();
    for (name, body) in [
        (
            "message_start",
            json!({"type":"message_start","message":{"usage":{"output_tokens":3,"cache_read_input_tokens":7}}}),
        ),
        (
            "message_delta",
            json!({"type":"message_delta","usage":{"output_tokens":"4.9"}}),
        ),
    ] {
        let event = Event {
            event_type: name.as_bytes().to_vec(),
            data: body.to_string().into_bytes(),
        };
        let mut decoded = decode_event(&event).expect("valid").expect("named");
        message.accumulate(&mut decoded).expect("accumulated");
    }
    assert_eq!(
        message.usage.normalized(),
        Usage {
            input: None,
            output: Some(4),
            cached_input: Some(7),
            ..Usage::default()
        }
    );
    let mut delta = json!({"type":"message_delta","usage":{"input_tokens":0}});
    message
        .accumulate(delta.as_object_mut().expect("object"))
        .expect("delta");
    let usage = message.usage.normalized();
    assert_eq!((usage.input, usage.output), (Some(7), Some(4)));
    assert!(usage.reported());
}
