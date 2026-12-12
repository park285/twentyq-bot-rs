SELECT count(*), count(*) FILTER(WHERE result='CORRECT'), count(*) FILTER(WHERE result='SURRENDER'),
       (SELECT count(DISTINCT user_id) FROM game_logs WHERE completed_at >= ?2),
       count(*) FILTER(WHERE completed_at >= ?1 - 86400000)
FROM game_sessions WHERE completed_at >= ?2
