UPDATE game_pending_messages
SET claim_status = 'claimed', claim_token = ?3, lease_until = ?4,
    claim_attempts = CASE WHEN continuation_token = claim_token THEN 1
        WHEN claim_attempts < 4294967296 THEN claim_attempts + 1 ELSE claim_attempts END,
    continuation_token = NULL
WHERE id = (
    SELECT id FROM game_pending_messages
    WHERE chat_id = ?1 AND claim_status IN ('queued', 'claimed')
    ORDER BY enqueued_at, id LIMIT 1
)
AND (claim_status = 'queued' OR lease_until <= ?2)
AND NOT EXISTS (SELECT 1 FROM scope_leases WHERE ordering_key = ?5 AND expires_at > ?2)
RETURNING id, user_id, payload, claim_attempts, model_started, enqueued_at
