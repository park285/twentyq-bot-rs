  AND NOT EXISTS (
      SELECT 1 FROM iris_reply_outbox AS prior
      WHERE prior.scope = o.scope AND prior.message_id = o.message_id
        AND ((prior.phase = o.phase AND prior.ordinal < o.ordinal)
          OR (o.phase = 'chain_reply' AND prior.phase IN ('reply', 'queued_reply')))
        AND prior.status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown')
  )
