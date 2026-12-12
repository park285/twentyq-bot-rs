SELECT session_payload_hash, logs_payload_hash FROM game_completion_analytics_events
WHERE session_id = ?1
