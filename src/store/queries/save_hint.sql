INSERT INTO game_runtime_hint_counts(game, chat_id, count, expires_at, updated_at)
VALUES ('twentyq', ?1, 1, ?2, ?3)
ON CONFLICT (game, chat_id) DO UPDATE SET count = 1, expires_at = excluded.expires_at, updated_at = excluded.updated_at
WHERE game_runtime_hint_counts.count = 0 OR game_runtime_hint_counts.expires_at <= ?3
