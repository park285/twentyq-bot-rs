UPDATE iris_reply_outbox
SET status = 'submitting', claim_token = ?2, lease_until = ?3, available_at = ?3,
    first_attempt_at = CASE WHEN status IN ('submitting', 'outcome_unknown') THEN first_attempt_at ELSE coalesce(first_attempt_at, ?4) END, attempts = attempts + 1, updated_at = ?4
WHERE id = ?1 AND (lease_until IS NULL OR lease_until <= ?4)
  AND status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown')
