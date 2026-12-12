DELETE FROM game_sessions
WHERE (id) IN (
    SELECT id FROM game_sessions
    WHERE completed_at < ?1
    ORDER BY completed_at LIMIT ?2
)
