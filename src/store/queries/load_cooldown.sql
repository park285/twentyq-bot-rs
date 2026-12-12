SELECT expires_at - ?3 FROM game_rate_limits
WHERE game = 'twentyq' AND chat_id = ?1 AND user_id = ?2 AND bucket = 'twentyq:guess' AND expires_at > ?3
