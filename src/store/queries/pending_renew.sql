UPDATE game_pending_messages SET lease_until = ?4
WHERE id = ?1 AND claim_status = 'claimed' AND claim_token = ?2 AND lease_until > ?3
