SELECT client_request_id, payload_hash FROM iris_reply_outbox
WHERE scope = 'twentyq' AND message_id = ?1 AND phase = ?2 AND ordinal = ?3
