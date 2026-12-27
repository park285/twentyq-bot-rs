UPDATE iris_reply_outbox
SET status = ?4, claim_token = NULL, lease_until = NULL, updated_at = ?3,
    client_request_id = ?5, available_at = ?6, iris_request_id = ?7, terminal_reason = ?8,
    attempts = iif(?4 = 'pending', 0, attempts),
    room_id = iif(?4 IN ('accepted', 'dead', 'permanent_conflict'), '', room_id),
    payload = iif(?4 IN ('accepted', 'dead', 'permanent_conflict'), NULL, payload),
    expires_at = iif(?4 IN ('accepted', 'dead', 'permanent_conflict'), max(expires_at, ?9), expires_at)
WHERE id = ?1 AND (
    (claim_token = ?2 AND status = 'submitting' AND lease_until > ?3)
    OR (?2 IS NULL AND ?4 IN ('dead', 'manual_review')
        AND status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown')
        AND available_at <= ?3 AND (lease_until IS NULL OR lease_until <= ?3))
)
