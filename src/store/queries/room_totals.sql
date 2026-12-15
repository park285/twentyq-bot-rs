SELECT count(*), count(*) FILTER (WHERE result = 'CORRECT')
FROM game_sessions WHERE chat_id = ?1 AND completed_at >= ?2 AND completed_at <= ?3
