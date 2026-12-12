UPDATE game_pending_messages
SET payload = ?4, claim_token = ?5, continuation_token = ?5, lease_until = ?3,
    claim_attempts = 1, model_started = 0, expires_at = ?6
WHERE id = ?1 AND claim_status = 'claimed' AND claim_token = ?2 AND lease_until > ?3
  AND chat_id = ?7 AND payload ->> 'messageId' = ?8
