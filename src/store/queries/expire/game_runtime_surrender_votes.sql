DELETE FROM game_runtime_surrender_votes
WHERE (rowid) IN (
    SELECT rowid FROM game_runtime_surrender_votes
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
