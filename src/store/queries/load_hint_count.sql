SELECT count FROM game_runtime_hint_counts
WHERE game = 'twentyq' AND chat_id = ?1 AND expires_at > ?2
