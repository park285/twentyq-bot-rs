SELECT s.session_id, s.category, s.target, s.result, s.participant_count, s.question_count, s.hint_count, r.transcript
FROM game_replay_transcripts r
JOIN game_sessions s USING(session_id)
WHERE r.expires_at > ?1
ORDER BY r.expires_at, r.rowid
