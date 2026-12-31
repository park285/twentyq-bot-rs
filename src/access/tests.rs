use super::*;

#[test]
fn enabled_access_requires_an_actual_room() {
    for rooms in ["", "  , "] {
        assert!(
            Access::from_env(&Env::from_pairs([
                ("TWENTYQ_ACCESS_ENABLED", "true"),
                ("TWENTYQ_ALLOWED_CHAT_IDS", rooms),
            ]))
            .is_err()
        );
    }
}
