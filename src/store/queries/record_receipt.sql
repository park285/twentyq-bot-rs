INSERT INTO game_completion_stats_events(session_id, user_id, payload_hash, recorded_at)
VALUES (?1, ?2, ?3, ?4)
ON CONFLICT (session_id, user_id) DO NOTHING
