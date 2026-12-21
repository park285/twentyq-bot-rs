SELECT id, room_id, payload, payload_hash
FROM iris_reply_outbox
WHERE id >= ?1 AND payload IS NOT NULL
  AND (payload ->> 'type' = 'image' OR json_type(payload, '$.image') IS NOT NULL)
ORDER BY id LIMIT 1
