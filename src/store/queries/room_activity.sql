SELECT l.user_id, coalesce(nullif(trim(n.last_sender), ''), l.sender)
FROM game_sessions AS s INDEXED BY sessions_room_stats
CROSS JOIN game_logs AS l ON l.session_id = s.session_id AND l.chat_id = s.chat_id
LEFT JOIN user_nickname_map AS n ON n.chat_id = s.chat_id AND n.user_id = l.user_id
    AND n.last_seen_at <= ?3
WHERE s.chat_id = ?1 AND s.completed_at BETWEEN ?2 AND ?3
ORDER BY l.user_id, s.completed_at DESC, l.id DESC
