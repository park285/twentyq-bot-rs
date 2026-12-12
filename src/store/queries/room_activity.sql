WITH activity AS (
    SELECT user_id, sender,
           row_number() OVER (PARTITION BY user_id ORDER BY completed_at DESC, id DESC) AS latest,
           count(*) OVER (PARTITION BY user_id) AS games
    FROM game_logs
    WHERE chat_id = ?1 AND completed_at >= ?2 AND completed_at < ?3
)
SELECT sender, games, count(*) OVER () AS participants FROM activity
WHERE latest = 1 ORDER BY games DESC, sender, user_id LIMIT 10
