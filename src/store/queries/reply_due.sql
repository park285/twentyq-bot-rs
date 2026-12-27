WHERE o.status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown')
  AND o.available_at <= ?1
  AND (o.lease_until IS NULL OR o.lease_until <= ?1)
  AND (?2 IS NULL OR o.expires_at <= ?2 OR o.first_attempt_at <= ?3
       OR o.attempts >= ?4 OR (o.status IN ('submitting', 'outcome_unknown') AND o.first_attempt_at IS NULL))
