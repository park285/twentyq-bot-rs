use super::*;
use std::assert_matches;

#[tokio::test]
async fn provider_failures_are_not_game_outcomes() {
    for (status, body) in [
        (
            400,
            r#"{"error":{"code":"safety","message":"private"}}"#.to_owned(),
        ),
        (400, r#"{"error":{"code":"invalid_argument"}}"#.to_owned()),
        (200, "a".repeat(MAX_RESPONSE + 1)),
        (429, "too many requests".to_owned()),
        (503, "unavailable".to_owned()),
    ] {
        let (client, listener) = local_client().await;
        let topic = topic();
        let (result, _) = tokio::join!(
            client.screen_property(&topic, "동물인가요", &[]),
            serve(listener, status, &body)
        );
        let Err(error) = result else { panic!() };
        assert!(!error.to_string().contains("private"));
        match status {
            400 if body.contains("safety") => assert_matches!(error, Error::Blocked),
            200 => assert_matches!(error, Error::TooLarge),
            _ => assert_matches!(error, Error::Http(s) if s.as_u16() == status),
        }
    }
}

#[tokio::test]
async fn a_bad_request_keeps_its_status_whatever_the_body_is() {
    for (media, body) in [
        ("text/html", "<html>".to_owned()),
        ("application/json", "a".repeat(MAX_RESPONSE + 1)),
    ] {
        let (client, listener) = local_client().await;
        let topic = topic();
        let (result, _) = tokio::join!(
            client.screen_property(&topic, "동물인가요", &[]),
            crate::test_http::serve_json(&listener, 400, media, &body)
        );
        std::assert_matches!(
            result.err(),
            Some(Error::Http(StatusCode::BAD_REQUEST)),
            "{media}"
        );
    }
}
