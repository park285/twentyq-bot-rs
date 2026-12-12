SELECT item FROM game_runtime_history
WHERE chat_id = ?1 AND expires_at > ?2 ORDER BY id
