UPDATE game_pending_messages AS p
SET claim_status = 'dead', claim_token = NULL, continuation_token = NULL, lease_until = NULL,
    claim_attempts = max(claim_attempts, 1), terminal_at = ?3, expires_at = ?4,
    terminal_reason = CASE WHEN model_started = 1 THEN ?5 ELSE 'inconsistent_identity' END
WHERE p.id = ?1 AND p.chat_id = CAST(?2 AS TEXT)
  AND p.claim_status IN ('queued', 'claimed')
  AND (p.claim_status = 'queued' OR p.lease_until <= ?3)
  AND (p.expires_at > ?3 OR (p.claim_status = 'claimed' AND p.continuation_token IS DISTINCT FROM p.claim_token))
  AND NOT EXISTS (SELECT 1 FROM scope_leases WHERE token = p.claim_token AND expires_at > ?3)
  AND NOT EXISTS (
      SELECT 1 FROM game_pending_messages AS prior
      WHERE prior.chat_id = p.chat_id AND prior.claim_status IN ('queued', 'claimed')
        AND (prior.enqueued_at, prior.id) < (p.enqueued_at, p.id)
        AND (prior.expires_at > ?3 OR (prior.claim_status = 'claimed' AND prior.continuation_token IS DISTINCT FROM prior.claim_token))
  )
