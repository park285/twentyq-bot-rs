UPDATE game_runtime_players SET sender = ?3, updated_at = ?5
WHERE game = 'twentyq' AND chat_id = ?1 AND user_id = ?2 AND ?3 <> '' AND expires_at > ?4 AND updated_at <= ?5
  AND EXISTS (SELECT 1 FROM game_runtime_sessions WHERE game = 'twentyq' AND chat_id = ?1 AND expires_at > ?4)
