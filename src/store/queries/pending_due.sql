SELECT p.chat_id, p.enqueued_at, p.id
FROM game_pending_messages AS p
WHERE p.chat_id > ?1 AND p.claim_status IN ('queued', 'claimed')
  AND (p.expires_at > ?2 OR (p.claim_status = 'claimed' AND p.continuation_token IS DISTINCT FROM p.claim_token))
  AND (p.claim_status = 'queued' OR p.lease_until <= ?2)
  AND NOT EXISTS (
      SELECT 1 FROM game_pending_messages AS prior
      WHERE prior.chat_id = p.chat_id AND prior.claim_status IN ('queued', 'claimed')
        AND (prior.enqueued_at, prior.id) < (p.enqueued_at, p.id)
        AND (prior.expires_at > ?2 OR (prior.claim_status = 'claimed' AND prior.continuation_token IS DISTINCT FROM prior.claim_token))
  )
ORDER BY p.chat_id, p.enqueued_at, p.id
