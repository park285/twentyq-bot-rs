DELETE FROM game_completion_analytics_events
WHERE (session_id) IN (
    SELECT session_id FROM game_completion_analytics_events
    WHERE recorded_at < ?1
    ORDER BY recorded_at LIMIT ?2
)
