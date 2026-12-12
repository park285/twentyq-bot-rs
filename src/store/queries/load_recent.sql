SELECT topic FROM game_runtime_topic_history
WHERE chat_id = ?1 AND scope = ?2 AND category = ?3 AND expires_at > ?4
ORDER BY created_at DESC, id DESC LIMIT 20
