SELECT user_id, last_sender, last_seen_at FROM user_nickname_map
ORDER BY last_seen_at DESC, id DESC LIMIT ?1 OFFSET ?2
