use super::*;
use time::format_description::well_known::Rfc3339;

fn millis(value: &str) -> i64 {
    let parsed = OffsetDateTime::parse(value, &Rfc3339).unwrap();
    i64::try_from(parsed.unix_timestamp_nanos() / 1_000_000).unwrap()
}

#[test]
fn weekly_and_monthly_periods_start_at_local_midnight() {
    for (instant, monday, first) in [
        ("2024-03-31T23:59:59.999+09:00", "2024-03-25", "2024-03-01"),
        ("2024-03-31T15:00:00Z", "2024-04-01", "2024-04-01"),
        ("2025-01-01T00:00:00+09:00", "2024-12-30", "2025-01-01"),
        ("2024-02-29T12:00:00+09:00", "2024-02-26", "2024-02-01"),
    ] {
        let now = millis(instant);
        let midnight = |day| millis(&format!("{day}T00:00:00+09:00"));
        assert_eq!(since(Period::Weekly, now).unwrap(), midnight(monday));
        assert_eq!(since(Period::Monthly, now).unwrap(), midnight(first));
    }
}
