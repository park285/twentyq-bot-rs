use super::*;
use http::HeaderValue;

#[tokio::test(start_paused = true)]
async fn limits_are_separate_for_valid_keys_and_observed_clients() {
    let env = Env::from_pairs([
        ("TWENTYQ_RATE_LIMIT_TRUSTED_PROXIES", "192.0.2.0/24"),
        ("RATE_LIMIT_REQUESTS_PER_MINUTE", "1"),
    ]);
    let gate = Gate::new(&env, Some(SecretString::new("local".into()))).unwrap();
    let ip: IpAddr = "192.0.2.4".parse().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-forwarded-for",
        HeaderValue::from_static("198.51.100.1, 192.0.2.9"),
    );
    assert_eq!(
        gate.authorize(&headers, ip).unwrap_err().status,
        StatusCode::UNAUTHORIZED
    );
    headers.insert("x-api-key", HeaderValue::from_static("unauthorized"));
    assert_eq!(
        gate.authorize(&headers, ip).unwrap_err().status,
        StatusCode::TOO_MANY_REQUESTS
    );
    headers.insert("x-api-key", HeaderValue::from_static("local"));
    assert_eq!(
        gate.authorize(&headers, ip).unwrap_err().status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert!(
        gate.authorize(&headers, "203.0.113.1".parse().unwrap())
            .is_ok()
    );
    tokio::time::advance(Duration::from_mins(1)).await;
    assert!(gate.authorize(&headers, ip).is_ok());
    assert_eq!(
        gate.authorize(&headers, ip).unwrap_err().status,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[test]
fn local_exceptions_require_a_direct_loopback_connection() {
    let gate = Gate::new(
        &Env::from_pairs([("RATE_LIMIT_REQUESTS_PER_MINUTE", "1")]),
        None,
    )
    .unwrap();
    let local = "127.0.0.1".parse().unwrap();
    let mut headers = HeaderMap::new();
    assert!(gate.authorize(&headers, local).is_ok());
    assert_eq!(
        gate.authorize(&headers, "192.0.2.1".parse().unwrap())
            .unwrap_err()
            .status,
        StatusCode::FORBIDDEN
    );
    for field in ["forwarded", "x-forwarded-for", "x-real-ip"] {
        headers.clear();
        headers.insert(field, HeaderValue::from_static("127.0.0.1"));
        assert_eq!(
            gate.authorize(&headers, local).unwrap_err().status,
            StatusCode::FORBIDDEN
        );
    }
}

#[test]
fn forwarded_addresses_only_apply_to_declared_proxies() {
    let gate = Gate::new(
        &Env::from_pairs([(
            "TWENTYQ_RATE_LIMIT_TRUSTED_PROXIES",
            "::ffff:192.0.2.4,192.0.2.8/29",
        )]),
        None,
    )
    .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-forwarded-for",
        HeaderValue::from_static("203.0.113.1, 198.51.100.2, 192.0.2.9"),
    );
    headers.append("x-forwarded-for", HeaderValue::from_static("192.0.2.10"));
    assert!(
        gate.authorize(&headers, "127.0.0.1".parse().unwrap())
            .is_err()
    );
    assert!(
        gate.authorize(&HeaderMap::new(), "203.0.113.1".parse().unwrap())
            .is_err()
    );
    let expected: IpAddr = "198.51.100.2".parse().unwrap();
    assert_eq!(
        gate.client("192.0.2.4".parse().unwrap(), &headers),
        expected
    );
    let outside = "203.0.113.7".parse().unwrap();
    assert_eq!(gate.client(outside, &headers), outside);
}

#[tokio::test(start_paused = true)]
async fn unauthenticated_flood_cannot_exhaust_valid_api_key_capacity() {
    let env = Env::from_pairs([
        ("RATE_LIMIT_REQUESTS_PER_MINUTE", "2"),
        ("RATE_LIMIT_CACHE_SIZE", "2"),
    ]);
    let gate = Gate::new(&env, Some(SecretString::new("secret".into()))).unwrap();
    let empty = HeaderMap::new();
    for host in ["203.0.113.1", "203.0.113.2"] {
        assert_eq!(
            gate.authorize(&empty, host.parse().unwrap())
                .unwrap_err()
                .status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        gate.authorize(&empty, "203.0.113.3".parse().unwrap())
            .unwrap_err()
            .status,
        StatusCode::TOO_MANY_REQUESTS
    );
    let mut valid = HeaderMap::new();
    valid.insert("x-api-key", HeaderValue::from_static("secret"));
    assert!(
        gate.authorize(&valid, "198.51.100.10".parse().unwrap())
            .is_ok()
    );
    assert!(
        gate.authorize(&valid, "198.51.100.11".parse().unwrap())
            .is_ok()
    );
}
