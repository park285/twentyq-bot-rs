use super::BadRequest;

fn parsed(body: &str) -> [Option<&'static str>; 3] {
    let BadRequest {
        safety_code,
        status,
        reason,
    } = BadRequest::from_body(body.as_bytes());
    [safety_code, status, reason]
}

#[test]
fn every_safety_code_is_recognized_whatever_else_the_body_holds() {
    for code in [
        "safety",
        "prohibited_content",
        "blocklist",
        "image_safety",
        "content_blocked",
    ] {
        let body = format!(r#"{{"error":{{"message":7,"details":42,"code":"{code}"}}}}"#);
        assert_eq!(parsed(&body), [Some(code), None, None]);
    }
}

#[test]
fn configuration_failures_are_read_from_the_status_and_the_details() {
    assert_eq!(
        parsed(r#"{"error":{"code":400,"status":"FAILED_PRECONDITION","details":42}}"#),
        [None, Some("FAILED_PRECONDITION"), None]
    );
    assert_eq!(
        parsed(r#"{"error":{"details":[5,{"reason":7},{"reason":"API_KEY_INVALID"}]}}"#),
        [None, None, Some("API_KEY_INVALID")]
    );
}

#[test]
fn unknown_or_malformed_bodies_name_nothing() {
    for body in [
        "",
        "not json",
        "null",
        "[]",
        r#"{"error":null}"#,
        r#"{"error":42}"#,
        r#"{"error":{"code":"invalid_request","status":"failed_precondition"}}"#,
        r#"{"error":{"code":"safety"}} trailing"#,
    ] {
        assert_eq!(parsed(body), [None; 3], "{body}");
    }
}
