SELECT user_id, sender FROM game_runtime_players
WHERE game = 'twentyq' AND chat_id = ?1 AND expires_at > ?2
