INSERT INTO user_nickname_map(chat_id, user_id, last_sender, last_seen_at, created_at)
SELECT ?1, ?2, ?3, updated_at, ?4 FROM game_runtime_players
WHERE game = 'twentyq' AND chat_id = ?5 AND user_id = ?2 AND expires_at > ?4
ON CONFLICT (chat_id, user_id) DO UPDATE SET last_sender = excluded.last_sender, last_seen_at = excluded.last_seen_at
WHERE user_nickname_map.last_seen_at <= excluded.last_seen_at
