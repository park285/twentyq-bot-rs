use super::*;
use serde_json::{Value, json};
const FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/worker-profile.json"
);

fn parse(value: &Value) -> Result<Workers, Error> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workers.json");
    std::fs::write(&file, value.to_string()).unwrap();
    Workers::from_env(&Env::from_pairs([(workercontract::PROFILE_FILE_ENV, file)]))
}

#[test]
fn existing_profile_supplies_worker_budgets_and_maintenance_intervals() {
    let workers =
        Workers::from_env(&Env::from_pairs([(workercontract::PROFILE_FILE_ENV, FILE)])).unwrap();
    assert_eq!(workers.inbox.count.get(), 16);
    assert_eq!(workers.inbox.budget.attempt, Duration::from_secs(85));
    assert_eq!(workers.inbox.budget.lease, Duration::from_secs(30));
    let hint = crate::model::HINT_QUESTION_TIMEOUT
        + crate::model::DECISION_TIMEOUT
        + crate::model::REVIEW_TIMEOUT
        + workers.inbox.budget.settlement * 2;
    assert!(hint <= workers.inbox.budget.attempt);
    assert_eq!(workers.cleanup, Duration::from_secs(60));
    assert_eq!(workers.active, Duration::from_millis(100));
    assert_eq!(
        workers.replies.delivery.horizon,
        iris_client::REPLY_AUTOMATIC_REPLAY_HORIZON
    );
}

#[test]
fn model_deadline_fits_the_inbox_attempt() {
    let workers =
        Workers::from_env(&Env::from_pairs([(workercontract::PROFILE_FILE_ENV, FILE)])).unwrap();
    workers.validate_llm(Duration::from_secs(60)).unwrap();
    assert!(workers.validate_llm(Duration::from_secs(61)).is_err());
    assert!(workers.validate_llm(Duration::from_secs(59)).is_err());
    assert!(workers.validate_llm(Duration::from_secs(76)).is_err());
}

#[test]
fn invalid_runtime_settings_stop_before_a_listener_or_database_is_opened() {
    let source: Value = serde_json::from_str(&std::fs::read_to_string(FILE).unwrap()).unwrap();
    for (path, wrong) in [
        ("/service", json!("other")),
        (
            "/workers/reply_outbox/executor/configured_workers",
            json!(2),
        ),
        (
            "/workers/webhook_inbox/queue/max_age/mode",
            json!("per_job"),
        ),
        ("/workers/webhook_inbox/settings/max_attempts", json!(0)),
        ("/workers/webhook_inbox/settings/lease_ms", json!(100)),
        ("/workers/webhook_inbox/settings/retry_max_ms", json!(200)),
        (
            "/workers/webhook_inbox/settings/cleanup_interval_ms",
            json!(0),
        ),
        (
            "/workers/webhook_inbox/settings/recovery_active_ms",
            json!(-1),
        ),
        ("/workers/reply_outbox/settings/batch_limit", json!(201)),
        (
            "/workers/reply_outbox/settings/replay_horizon_ms",
            json!(518_400_001),
        ),
        (
            "/workers/reply_outbox/settings/sample_timeout_ms",
            json!(30_000),
        ),
        (
            "/workers/reply_outbox/settings/sweep_budget_ms",
            json!(30_001),
        ),
        (
            "/workers/reply_outbox/settings/finish_timeout_ms",
            json!(15_001),
        ),
    ] {
        let mut value = source.clone();
        *value.pointer_mut(path).unwrap() = wrong;
        assert!(parse(&value).is_err(), "{path}");
    }
}

#[test]
fn a_settlement_that_outlives_the_lease_is_rejected() {
    let mut value: Value = serde_json::from_str(&std::fs::read_to_string(FILE).unwrap()).unwrap();
    value["workers"][INBOX]["settings"]["settle_timeout_ms"] = 10_000.into();
    assert!(parse(&value).is_err());
}

#[test]
fn retired_workers_and_misspelled_settings_are_invalid() {
    let source: Value = serde_json::from_str(&std::fs::read_to_string(FILE).unwrap()).unwrap();
    for retired in ["pending_queue", "player_registration"] {
        let mut value = source.clone();
        value["workers"][retired] = source["workers"][REPLY].clone();
        assert!(parse(&value).is_err(), "{retired}");
    }
    let mut extra = source;
    extra["workers"][INBOX]["settings"]["retry_Base_ms"] = 1000.into();
    assert!(parse(&extra).is_err());
}
