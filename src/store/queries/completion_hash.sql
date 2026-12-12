SELECT payload_hash FROM game_completion_stats_events
WHERE session_id = ?1 AND user_id = ?2
