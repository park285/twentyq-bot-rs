UPDATE game_pending_messages
SET claim_status = 'dead', claim_token = NULL, continuation_token = NULL,
    lease_until = NULL, terminal_at = ?2, terminal_reason = ?3, expires_at = ?4
WHERE game = 'twentyq' AND chat_id = ?1 AND claim_status = 'claimed'
  AND model_started = 1 AND lease_until <= ?2
