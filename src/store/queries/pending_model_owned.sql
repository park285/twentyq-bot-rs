SELECT 1 FROM game_pending_messages
WHERE id = ?1 AND claim_status = 'claimed' AND claim_token = ?2 AND lease_until > ?3 AND model_started = 1
