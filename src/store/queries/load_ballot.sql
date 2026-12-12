SELECT vote FROM game_runtime_surrender_votes
WHERE game = 'twentyq' AND chat_id = ?1 AND expires_at > ?2
