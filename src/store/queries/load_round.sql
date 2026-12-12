SELECT secret, created_at, expires_at FROM game_runtime_sessions
WHERE game = 'twentyq' AND chat_id = ?1 AND expires_at > ?2
