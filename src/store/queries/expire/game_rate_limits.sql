DELETE FROM game_rate_limits
WHERE (game, chat_id, user_id, bucket) IN (
    SELECT game, chat_id, user_id, bucket FROM game_rate_limits
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
