UPDATE iris_webhook_inbox
SET status = 'processing', claim_token = ?2, lease_until = ?3, available_at = ?3,
    attempts = attempts + 1, updated_at = ?1
WHERE id = (
    SELECT candidate.id
    FROM iris_webhook_inbox AS candidate
    LEFT JOIN scope_leases AS lock
      ON lock.ordering_key = candidate.ordering_key AND lock.expires_at > ?1
    WHERE candidate.status IN ('pending', 'processing')
      AND candidate.available_at <= ?1
      AND (candidate.status = 'pending' OR candidate.lease_until <= ?1)
      AND lock.token IS NULL
      AND NOT EXISTS (
          SELECT 1 FROM iris_webhook_inbox AS prior
          WHERE prior.ordering_key = candidate.ordering_key
            AND prior.status IN ('pending', 'processing')
            AND prior.id < candidate.id
      )
    ORDER BY candidate.available_at, candidate.id
    LIMIT 1
)
RETURNING id, ordering_key, message_id, payload, attempts, model_started
