SELECT sender, count(*) AS games, count(*) OVER () AS participants FROM game_logs
WHERE chat_id = ?1 AND completed_at >= ?2 AND completed_at < ?3
GROUP BY sender ORDER BY games DESC, sender LIMIT 10
