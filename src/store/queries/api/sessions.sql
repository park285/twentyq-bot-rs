SELECT chat_id, secret ->> 'category', secret ->> 'target', (expires_at - ?1 + 500) / 1000
FROM game_runtime_sessions
WHERE expires_at > ?1
ORDER BY updated_at DESC, chat_id LIMIT ?2 OFFSET ?3
