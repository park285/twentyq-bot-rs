DELETE FROM game_completion_stats_events
WHERE (session_id, user_id) IN (
    SELECT session_id, user_id FROM game_completion_stats_events
    WHERE recorded_at < ?1
    ORDER BY recorded_at LIMIT ?2
)
