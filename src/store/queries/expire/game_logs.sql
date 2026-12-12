DELETE FROM game_logs
WHERE (id) IN (
    SELECT id FROM game_logs
    WHERE completed_at < ?1
    ORDER BY completed_at LIMIT ?2
)
