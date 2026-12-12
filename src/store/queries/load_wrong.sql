SELECT DISTINCT guess FROM game_runtime_wrong_guesses
WHERE game = 'twentyq' AND chat_id = ?1 AND expires_at > ?2 ORDER BY guess
