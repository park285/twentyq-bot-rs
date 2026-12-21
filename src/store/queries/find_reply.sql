SELECT o.client_request_id, coalesce(media.migrated_payload_hash, o.payload_hash) AS payload_hash, o.attempts, o.first_attempt_at, o.status,
       o.created_at, o.updated_at, o.expires_at, o.room_id, o.payload,
       coalesce(cursor.chunks_sent, 0) AS chunks_sent, admission.binding, admission.chunks, o.id, media.data AS image_bytes
FROM iris_reply_outbox AS o
LEFT JOIN game_reply_media AS media ON media.reply_id = o.id
LEFT JOIN game_reply_chunk_cursor AS cursor ON cursor.reply_id = o.id
LEFT JOIN game_waiting_admission AS admission ON admission.reply_id = o.id
WHERE o.scope = 'twentyq' AND o.message_id = ?1 AND o.phase = ?2 AND o.ordinal = ?3
