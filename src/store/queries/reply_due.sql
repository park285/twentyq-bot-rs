SELECT o.id, o.message_id, o.phase, o.ordinal, o.room_id, o.client_request_id, o.payload,
       coalesce(media.migrated_payload_hash, o.payload_hash) AS payload_hash, o.status, o.attempts, o.first_attempt_at, o.expires_at,
       coalesce(cursor.chunks_sent, 0),
       CASE WHEN o.phase IN ('waiting', 'queued_waiting', 'chain_waiting', 'notice', 'queued_notice') THEN
           EXISTS (
               SELECT 1 FROM iris_reply_outbox AS final
               WHERE final.scope = o.scope AND final.message_id = o.message_id
                 AND final.phase = CASE o.phase
                     WHEN 'waiting' THEN 'reply'
                     WHEN 'queued_waiting' THEN 'queued_reply'
                     ELSE 'chain_reply' END
                 AND final.ordinal = 0 AND final.status = 'accepted'
           )
       ELSE FALSE END, o.created_at, o.updated_at, media.data AS image_bytes,
       json_type(o.payload, '$.image') IS NOT NULL AS legacy_image
FROM iris_reply_outbox AS o
LEFT JOIN game_reply_media AS media ON media.reply_id = o.id
LEFT JOIN game_reply_chunk_cursor AS cursor ON cursor.reply_id = o.id
WHERE o.status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown')
  AND o.available_at <= ?1
  AND (o.lease_until IS NULL OR o.lease_until <= ?1)
  AND (?2 IS NULL OR o.expires_at <= ?2 OR o.first_attempt_at <= ?3
       OR o.attempts >= ?4 OR (o.status IN ('submitting', 'outcome_unknown') AND o.first_attempt_at IS NULL))
  AND NOT EXISTS (
      SELECT 1 FROM iris_reply_outbox AS prior
      WHERE prior.scope = o.scope AND prior.message_id = o.message_id
        AND ((prior.phase = o.phase AND prior.ordinal < o.ordinal)
          OR (o.phase = 'chain_reply' AND prior.phase IN ('reply', 'queued_reply')))
        AND prior.status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown')
  )
ORDER BY o.available_at, o.created_at, o.id LIMIT 1
