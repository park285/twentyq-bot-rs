INSERT INTO game_pending_messages(game, chat_id, user_id, payload, enqueued_at, expires_at)
VALUES ('twentyq', ?1, ?2, ?3, ?4, ?5)
RETURNING id
