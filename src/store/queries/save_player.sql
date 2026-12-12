INSERT INTO game_runtime_players(game, chat_id, user_id, sender, expires_at, created_at, updated_at)
VALUES ('twentyq', ?1, ?2, ?3, ?4, ?5, ?5)
ON CONFLICT (game, chat_id, user_id) DO UPDATE SET
    sender = coalesce(nullif(excluded.sender, ''), game_runtime_players.sender), expires_at = excluded.expires_at, updated_at = excluded.updated_at
