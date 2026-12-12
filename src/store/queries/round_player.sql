SELECT EXISTS (SELECT 1 FROM game_runtime_players WHERE game = 'twentyq' AND chat_id = ?1 AND user_id = ?2)
