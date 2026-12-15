UPDATE iris_reply_outbox
SET status = 'manual_review', claim_token = NULL, lease_until = NULL, updated_at = ?2, terminal_reason = ?3
WHERE id = ?1 AND available_at <= ?2 AND (lease_until IS NULL OR lease_until <= ?2)
  AND status IN ('pending','submitting','retryable_pre_dispatch','outcome_unknown')
