SELECT o.id, o.message_id, o.phase, o.ordinal, o.room_id, o.client_request_id, o.payload,
       coalesce(media.migrated_payload_hash, o.payload_hash) AS payload_hash, o.status, o.attempts, o.first_attempt_at, o.expires_at,
       coalesce(cursor.chunks_sent, 0), FALSE, o.created_at, o.updated_at, media.data AS image_bytes
FROM iris_reply_outbox AS o
LEFT JOIN game_reply_media AS media ON media.reply_id = o.id
LEFT JOIN game_reply_chunk_cursor AS cursor ON cursor.reply_id = o.id
WHERE o.status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown')
