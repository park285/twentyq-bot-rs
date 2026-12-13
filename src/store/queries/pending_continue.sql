UPDATE game_pending_messages
SET payload = ?4, claim_token = ?5, continuation_token = ?5, lease_until = ?3,
    claim_attempts = 1, model_started = 0
WHERE id = ?1 AND claim_status = 'claimed' AND claim_token = ?2 AND lease_until > ?3
  AND chat_id = ?6 AND payload ->> 'messageId' = ?7
