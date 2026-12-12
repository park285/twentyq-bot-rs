DELETE FROM game_runtime_hint_counts
WHERE (game, chat_id) IN (
    SELECT game, chat_id FROM game_runtime_hint_counts
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
