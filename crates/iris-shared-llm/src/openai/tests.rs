use serde_json::{Value, json};

use super::{failure_code, structured_request, structured_response};
use crate::{ErrorKind, Usage};

#[test]
fn structured_schema_is_strict_and_storage_is_disabled() {
    let schema = json!({
        "type":"object", "properties":{"x":{"type":["string","null"]}},
        "required":["x"], "additionalProperties":false
    });
    let body = structured_request("model", "rules", "input", schema.clone(), 128).unwrap();
    assert_eq!(
        body,
        json!({
            "model":"model", "instructions":"rules", "input":"input", "store":false,
            "max_output_tokens":128,
            "text":{"format":{"type":"json_schema","name":"result","schema":schema,"strict":true}}
        })
    );
    assert_eq!(
        structured_request("model", "rules", "input", Value::Null, 128)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidRequest
    );
}

#[test]
fn terminal_parts_preserve_text_and_partial_usage() {
    let raw = br#"{
        "status":"completed", "error":null, "incomplete_details":null,
        "output":[
            {"type":"reasoning","summary":[]},
            {"type":"message","status":"completed","role":"assistant","content":[
                {"type":"output_text","text":"{\"x\":\"a "},
                {"type":"output_text","text":"b\"}"}
            ]}
        ],
        "usage":{"input_tokens":0,"input_tokens_details":{"cached_tokens":0},
                 "output_tokens_details":{"reasoning_tokens":3}}
    }"#;
    let (text, usage) = structured_response(raw).unwrap();
    assert_eq!(text, r#"{"x":"a b"}"#);
    assert_eq!(
        usage,
        Usage {
            input: Some(0),
            cached_input: Some(0),
            reasoning_output: Some(3),
            ..Usage::default()
        }
    );
}

#[test]
fn incomplete_and_blocked_results_never_return_partial_answers() {
    for (raw, expected) in [
        (
            r#"{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}"#,
            ErrorKind::Limit,
        ),
        (
            r#"{"status":"incomplete","incomplete_details":{"reason":"content_filter"}}"#,
            ErrorKind::Refused,
        ),
        (r#"{"status":"incomplete"}"#, ErrorKind::Incomplete),
        (
            r#"{"error":{"code":"server_error","message":"secret"}}"#,
            ErrorKind::Provider,
        ),
        (
            r#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"{}"},{"type":"refusal","refusal":"secret"}]}]}"#,
            ErrorKind::Refused,
        ),
        (
            r#"{"status":"completed","output":[{"type":"message","status":"incomplete","content":[{"type":"output_text","text":"{}"}]}]}"#,
            ErrorKind::Incomplete,
        ),
    ] {
        let error = structured_response(raw.as_bytes()).unwrap_err();
        assert_eq!(error.kind(), expected);
        assert!(!error.to_string().contains("secret"));
    }
}

#[test]
fn rejects_malformed_output_even_alongside_valid_text() {
    for raw in [
        r#"{"status":"completed","output":["#,
        r#"{"output":[{"type":"message","content":[{"type":"output_text","text":"{}"}]}]}"#,
        r#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"  "}]}]}"#,
        r#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":1}]}]}"#,
        r#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"{}"}]},{"type":"function_call"}]}"#,
        r#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"{}"}]}],"unknown":{"a":0,"\u0061":1}}"#,
    ] {
        assert_eq!(
            structured_response(raw.as_bytes()).unwrap_err().kind(),
            ErrorKind::InvalidResponse,
            "{raw}"
        );
    }
}

#[test]
fn explicit_final_answer_joins_only_its_own_segments() {
    let raw = br#"{"status":"completed","output":[
        {"type":"message","phase":"commentary","content":[{"type":"output_text","text":"thinking"}]},
        {"type":"message","content":[{"type":"output_text","text":"{}"}]},
        {"type":"message","phase":"final_answer","content":[
            {"type":"output_text","text":"{\"answer\":"},{"type":"output_text","text":"42}"}
        ]},
        {"type":"message","phase":"commentary","content":[{"type":"output_text","text":"done"}]}
    ]}"#;
    assert_eq!(structured_response(raw).unwrap().0, r#"{"answer":42}"#);
}

#[test]
fn invalid_neighbors_reject_an_explicit_answer_after_reporting_usage() {
    for phase in [r#""phase":"commentary","#, ""] {
        for content in [
            "false",
            "null",
            "[]",
            "[null]",
            r#"[{"type":"output_text","text":"ok"},false]"#,
            r#"[{"type":"output_text","text":false}]"#,
            r#"[{"type":"output_text"}]"#,
            r#"[{"type":"unknown","text":"ok"}]"#,
        ] {
            let answer = r#"{"type":"message","phase":"final_answer","content":[{"type":"output_text","text":"ok"}]}"#;
            let bad = format!(r#"{{"type":"message",{phase}"content":{content}}}"#);
            for (first, second) in [(bad.as_str(), answer), (answer, bad.as_str())] {
                let raw = format!(
                    r#"{{"status":"completed","usage":{{"output_tokens":5}},"output":[{first},{second}]}}"#
                );
                let mut observed = None;
                let result =
                    super::structured_response_with_usage(raw.as_bytes(), |u| observed = Some(u));
                assert_eq!(result, Err(super::Error::InvalidResponse), "{raw}");
                assert_eq!(observed.and_then(|usage| usage.output), Some(5));
            }
        }
    }
}

#[test]
fn requires_a_single_answer_and_honors_refusals_across_phases() {
    for raw in [
        r#"{"status":"completed","output":[
            {"type":"message","phase":"commentary","content":[{"type":"output_text","text":"{}"}]}
        ]}"#,
        r#"{"status":"completed","output":[
            {"type":"message","phase":"unknown","content":[{"type":"output_text","text":"{}"}]}
        ]}"#,
        r#"{"status":"completed","output":[
            {"type":"message","phase":"final_answer","content":[{"type":"output_text","text":"{}"}]},
            {"type":"message","phase":"final_answer","content":[{"type":"output_text","text":"{}"}]}
        ]}"#,
        r#"{"status":"completed","output":[
            {"type":"message","content":[{"type":"output_text","text":"{}"}]},
            {"type":"message","content":[{"type":"output_text","text":"{}"}]}
        ]}"#,
    ] {
        assert_eq!(
            structured_response(raw.as_bytes()).unwrap_err().kind(),
            ErrorKind::InvalidResponse
        );
    }
    let raw = br#"{"status":"completed","output":[
        {"type":"message","phase":"final_answer","content":[{"type":"output_text","text":"{}"}]},
        {"type":"message","phase":"commentary","content":[{"type":"refusal"}]}
    ]}"#;
    assert_eq!(structured_response(raw), Err(super::Error::Refused));
    let raw = br#"{"status":"completed","output":[
        {"type":"message","phase":"commentary","content":false},
        {"type":"message","phase":"final_answer","content":[{"type":"output_text","text":"ok"}]},
        {"type":"message","content":[null,{"type":"refusal"}]}
    ]}"#;
    assert_eq!(structured_response(raw), Err(super::Error::Refused));
}

#[test]
fn malformed_usage_never_reaches_the_observer() {
    for count in ["false", "3.9", r#""3""#, "-1", "9223372036854775808"] {
        for field in [
            format!(r#""input_tokens":{count}"#),
            format!(r#""output_tokens":{count}"#),
            format!(r#""total_tokens":{count}"#),
            format!(r#""input_tokens_details":{{"cached_tokens":{count}}}"#),
            format!(r#""input_tokens_details":{{"cache_write_tokens":{count}}}"#),
            format!(r#""output_tokens_details":{{"reasoning_tokens":{count}}}"#),
        ] {
            let raw = format!(
                r#"{{"status":"completed","output":[{{"type":"message","content":[{{"type":"output_text","text":"ok"}}]}}],"usage":{{{field}}}}}"#
            );
            let mut observed = None;
            let result =
                super::structured_response_with_usage(raw.as_bytes(), |u| observed = Some(u));
            assert_eq!(result, Err(super::Error::InvalidResponse), "{field}");
            assert_eq!(observed, None);
        }
    }
}

#[test]
fn reports_real_usage_before_terminal_and_visible_output_checks() {
    for (fields, expected) in [
        (r#""status":"incomplete""#, ErrorKind::Incomplete),
        (
            r#""incomplete_details":{"reason":"max_output_tokens"}"#,
            ErrorKind::Limit,
        ),
        (r#""error":{"code":"server_error"}"#, ErrorKind::Provider),
        (
            r#""status":"completed","output":[{"type":"message","content":[{"type":"refusal"}]}]"#,
            ErrorKind::Refused,
        ),
        (
            r#""status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":1}]}]"#,
            ErrorKind::InvalidResponse,
        ),
    ] {
        let raw = format!(r#"{{{fields},"usage":{{"input_tokens":0,"output_tokens":5}}}}"#);
        let mut observed = None;
        let result = super::structured_response_with_usage(raw.as_bytes(), |u| observed = Some(u));
        assert_eq!(result.unwrap_err().kind(), expected);
        assert_eq!(
            observed,
            Some(Usage {
                input: Some(0),
                output: Some(5),
                ..Usage::default()
            })
        );
    }
    for raw in [
        r#"{"status":"failed"}"#,
        r#"{"status":"failed","usage":null}"#,
        r#"{"status":"failed","usage":{}}"#,
    ] {
        let mut observed = None;
        let result = super::structured_response_with_usage(raw.as_bytes(), |u| observed = Some(u));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Provider);
        assert_eq!(observed, None);
    }
}

#[test]
fn failure_codes_skip_unsafe_values_and_never_expose_messages() {
    let raw =
        br#"{"code":"bad code","message":"secret","response":{"error":{"code":" server_error "}}}"#;
    assert_eq!(failure_code(raw).as_deref(), Some("server_error"));
    assert_eq!(
        failure_code(br#"{"code":"bad code","message":"secret"}"#),
        None
    );
}
