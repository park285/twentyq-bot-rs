DELETE FROM game_runtime_wrong_guesses
WHERE (rowid) IN (
    SELECT rowid FROM game_runtime_wrong_guesses
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
