use super::*;

#[test]
fn capture_deadline_requires_an_absolute_time() {
    assert_eq!(capture_deadline(&Env::default()).unwrap(), None);
    let configured =
        |raw| capture_deadline(&Env::from_pairs([("TWENTYQ_REPLAY_CAPTURE_UNTIL", raw)]));
    assert_eq!(
        configured("2027-01-15T17:00:01+09:00").unwrap(),
        Some(1_800_000_001_000)
    );
    for invalid in ["2027-01-15", "2027-01-15T08:00:01", "7d", "false"] {
        std::assert_matches!(configured(invalid), Err(Error::CaptureDeadline));
    }
}
