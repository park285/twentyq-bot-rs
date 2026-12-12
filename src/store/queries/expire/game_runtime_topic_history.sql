DELETE FROM game_runtime_topic_history
WHERE (id) IN (
    SELECT id FROM game_runtime_topic_history
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
