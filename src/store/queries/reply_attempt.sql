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
