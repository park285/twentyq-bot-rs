SELECT count(*), count(*) FILTER(WHERE result='CORRECT'), count(*) FILTER(WHERE result='SURRENDER'),
       (SELECT count(DISTINCT l.user_id) FROM game_sessions AS s
        JOIN game_logs AS l ON l.session_id = s.session_id AND l.chat_id = s.chat_id
        WHERE s.completed_at BETWEEN ?2 AND ?1),
       count(*) FILTER(WHERE completed_at >= ?1 - 86400000)
FROM game_sessions WHERE completed_at BETWEEN ?2 AND ?1
