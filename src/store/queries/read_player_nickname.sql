SELECT user_id, sender FROM game_runtime_players
WHERE game = 'twentyq' AND chat_id = ?1 AND lower(trim(sender)) = lower(trim(?2)) AND expires_at > ?3
  AND EXISTS (SELECT 1 FROM game_runtime_sessions WHERE game = 'twentyq' AND chat_id = ?1 AND expires_at > ?3)
ORDER BY updated_at DESC, user_id LIMIT 1
