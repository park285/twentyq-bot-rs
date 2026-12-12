DELETE FROM game_runtime_sessions
WHERE (rowid) IN (
    SELECT rowid FROM game_runtime_sessions
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
