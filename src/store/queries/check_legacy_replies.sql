SELECT o.id, o.message_id, o.phase, o.ordinal, o.room_id, o.client_request_id, o.payload,
       o.payload_hash, o.status, o.attempts, o.first_attempt_at, o.expires_at,
       coalesce(cursor.chunks_sent, 0), FALSE, o.created_at, o.updated_at
FROM iris_reply_outbox AS o
LEFT JOIN game_reply_chunk_cursor AS cursor ON cursor.reply_id = o.id
WHERE o.status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown')
