SELECT CAST(min(max(coalesce(o.lease_until, o.available_at),
    CASE
        WHEN o.attempts >= ?4 OR (o.status IN ('submitting', 'outcome_unknown') AND o.first_attempt_at IS NULL)
            THEN o.available_at
        WHEN o.first_attempt_at IS NULL THEN o.expires_at - ?5
        ELSE min(o.expires_at - ?5, o.first_attempt_at + ?6)
    END)) AS INTEGER)
FROM iris_reply_outbox AS o
WHERE o.status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown')
  AND (o.available_at, o.created_at, o.id) < (?1, ?2, ?3)
