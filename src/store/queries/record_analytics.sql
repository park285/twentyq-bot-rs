INSERT INTO game_completion_analytics_events(session_id, session_payload_hash, logs_payload_hash, recorded_at)
VALUES (?1, ?2, ?3, ?4)
ON CONFLICT (session_id) DO NOTHING
