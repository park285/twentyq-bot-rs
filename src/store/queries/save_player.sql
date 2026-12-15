INSERT INTO game_runtime_players(game, chat_id, user_id, sender, expires_at, created_at, updated_at)
VALUES ('twentyq', ?1, ?2, ?3, ?4, ?5, ?6)
ON CONFLICT (game, chat_id, user_id) DO UPDATE SET
    sender = iif(excluded.sender <> '' AND excluded.updated_at >= game_runtime_players.updated_at,
        excluded.sender, game_runtime_players.sender),
    expires_at = excluded.expires_at,
    updated_at = iif(excluded.sender = '', game_runtime_players.updated_at,
        max(game_runtime_players.updated_at, excluded.updated_at))
