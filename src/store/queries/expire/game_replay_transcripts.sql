DELETE FROM game_replay_transcripts
WHERE rowid IN (
    SELECT rowid FROM game_replay_transcripts
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
