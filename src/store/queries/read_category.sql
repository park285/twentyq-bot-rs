SELECT json_extract(category_stats_json, ?3)
FROM user_stats WHERE chat_id = ?1 AND user_id = ?2
