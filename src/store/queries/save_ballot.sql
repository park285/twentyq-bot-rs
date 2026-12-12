INSERT INTO game_runtime_surrender_votes(game, chat_id, vote, expires_at, updated_at)
VALUES ('twentyq', ?1, ?2, ?3, ?4)
ON CONFLICT (game, chat_id) DO UPDATE SET
    vote = excluded.vote, expires_at = excluded.expires_at, updated_at = excluded.updated_at
