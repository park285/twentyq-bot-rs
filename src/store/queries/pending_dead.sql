UPDATE game_pending_messages
SET claim_status = 'dead', claim_token = NULL, continuation_token = NULL,
    lease_until = NULL, payload = '{}', terminal_at = ?3, terminal_reason = ?4, expires_at = ?5
WHERE id = ?1 AND claim_status = 'claimed' AND claim_token = ?2 AND lease_until > ?3
