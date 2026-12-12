UPDATE game_pending_messages
SET lease_until = ?4, continuation_token = claim_token
WHERE id = ?1 AND claim_token = ?2 AND claim_status = 'claimed'
  AND lease_until > ?3 AND model_started = 0 AND continuation_token IS NULL
