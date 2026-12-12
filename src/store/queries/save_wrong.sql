INSERT INTO game_runtime_wrong_guesses(game, chat_id, user_id, guess, expires_at, created_at)
VALUES ('twentyq', ?1, ?2, ?3, ?4, ?5)
ON CONFLICT (game, chat_id, user_id, guess) DO UPDATE SET expires_at = excluded.expires_at, created_at = excluded.created_at
