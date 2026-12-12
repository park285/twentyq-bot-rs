DELETE FROM game_runtime_players
WHERE (game, chat_id, user_id) IN (
    SELECT game, chat_id, user_id FROM game_runtime_players
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
