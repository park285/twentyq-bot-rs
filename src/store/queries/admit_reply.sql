INSERT INTO iris_reply_outbox (
    scope, message_id, phase, ordinal, room_id, client_request_id, payload, payload_hash,
    available_at, created_at, updated_at, expires_at
)
VALUES ('twentyq', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?10, ?8, ?8, ?9)
ON CONFLICT (scope, message_id, phase, ordinal) DO NOTHING
