SELECT guess, max(created_at) FROM game_runtime_wrong_guesses
WHERE game = 'twentyq' AND chat_id = ?1 AND expires_at > ?2
GROUP BY guess
