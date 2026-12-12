SELECT user_id, last_sender FROM user_nickname_map
WHERE chat_id = ?1 AND lower(trim(last_sender)) = lower(trim(?2))
ORDER BY last_seen_at DESC, user_id LIMIT 1
