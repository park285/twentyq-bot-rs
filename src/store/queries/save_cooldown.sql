INSERT INTO game_rate_limits(game, chat_id, user_id, bucket, expires_at)
VALUES ('twentyq', ?1, ?2, 'twentyq:guess', ?3)
ON CONFLICT (game, chat_id, user_id, bucket) DO UPDATE SET expires_at = excluded.expires_at
WHERE game_rate_limits.expires_at <= ?4
