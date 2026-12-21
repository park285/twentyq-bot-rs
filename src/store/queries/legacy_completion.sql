SELECT EXISTS (SELECT 1 FROM game_completion_stats_events WHERE session_id = ?1)
    OR EXISTS (SELECT 1 FROM game_completion_analytics_events WHERE session_id = ?1)
    OR EXISTS (SELECT 1 FROM game_sessions WHERE session_id = ?1)
    OR EXISTS (SELECT 1 FROM game_logs WHERE session_id = ?1)
