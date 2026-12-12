UPDATE game_pending_messages SET model_started = 1
WHERE id = ?1 AND claim_status = 'claimed' AND claim_token = ?2 AND lease_until > ?3 AND model_started = 0
