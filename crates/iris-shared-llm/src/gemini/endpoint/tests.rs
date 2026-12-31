use super::{API_KEY_HEADER, api_key_value, vertex_base_url};

#[test]
fn a_location_selects_its_vertex_host() {
    for (location, expected) in [
        ("global", "https://aiplatform.googleapis.com/"),
        ("us", "https://aiplatform.us.rep.googleapis.com/"),
        ("eu", "https://aiplatform.eu.rep.googleapis.com/"),
        (
            "asia-northeast3",
            "https://asia-northeast3-aiplatform.googleapis.com/",
        ),
    ] {
        assert_eq!(vertex_base_url(location), expected);
    }
}

#[test]
fn a_key_header_never_prints_the_key() {
    let value = api_key_value("test-only-key").expect("key");
    assert_eq!(value.to_str().ok(), Some("test-only-key"));
    assert_eq!(format!("{value:?}"), "Sensitive");
    assert_eq!(API_KEY_HEADER.as_str(), "x-goog-api-key");
    assert!(api_key_value("line\nbreak").is_err());
}
