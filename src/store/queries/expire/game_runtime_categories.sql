DELETE FROM game_runtime_categories
WHERE (game, chat_id) IN (
    SELECT game, chat_id FROM game_runtime_categories
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
