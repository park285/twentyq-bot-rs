SELECT chat_id, secret ->> 'category', secret ->> 'target', (expires_at - ?1 + 500) / 1000
FROM game_runtime_sessions WHERE game = 'twentyq' AND chat_id = ?2 AND expires_at > ?1
