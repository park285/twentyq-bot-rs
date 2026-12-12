UPDATE game_runtime_players SET sender = ?3, updated_at = ?4
WHERE game = 'twentyq' AND chat_id = ?1 AND user_id = ?2 AND ?3 <> '' AND sender <> ?3 AND expires_at > ?4
