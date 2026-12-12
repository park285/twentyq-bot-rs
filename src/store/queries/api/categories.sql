SELECT category, count(*), count(*) FILTER(WHERE result = 'CORRECT'),
       1.0 * count(*) FILTER(WHERE result='SURRENDER') / count(*)
FROM game_sessions
GROUP BY category ORDER BY count(*) DESC, category
