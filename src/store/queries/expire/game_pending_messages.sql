DELETE FROM game_pending_messages
WHERE (id) IN (
    SELECT id FROM game_pending_messages
    WHERE (claim_status IN ('queued', 'dead') OR continuation_token = claim_token) AND expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
