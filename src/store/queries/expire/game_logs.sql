DELETE FROM game_logs
WHERE (id) IN (
    SELECT id FROM game_logs AS l
    WHERE completed_at < ?1
      AND NOT EXISTS (SELECT 1 FROM game_sessions AS s
                      WHERE s.session_id=l.session_id AND s.chat_id=l.chat_id AND s.completed_at>=?1)
    ORDER BY completed_at LIMIT ?2
)
