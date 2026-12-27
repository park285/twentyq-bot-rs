WHERE o.status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown')
  AND o.available_at <= ?1
  AND (o.lease_until IS NULL OR o.lease_until <= ?1)
  AND (?2 IS NULL OR o.expires_at <= ?2 OR o.first_attempt_at <= ?3
       OR o.attempts >= ?4 OR (o.status IN ('submitting', 'outcome_unknown') AND o.first_attempt_at IS NULL))
  AND NOT EXISTS (
      SELECT 1 FROM iris_reply_outbox AS prior
      WHERE prior.scope = o.scope AND prior.message_id = o.message_id
        AND ((prior.phase = o.phase AND prior.ordinal < o.ordinal)
          OR (o.phase = 'chain_reply' AND prior.phase IN ('reply', 'queued_reply')))
        AND prior.status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown')
  )
