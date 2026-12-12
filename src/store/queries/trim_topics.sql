DELETE FROM game_runtime_topic_history WHERE id IN (
    SELECT id FROM game_runtime_topic_history WHERE chat_id = ?1 AND scope = ?2 AND category = ?3
    ORDER BY created_at DESC, id DESC LIMIT -1 OFFSET 20
)
