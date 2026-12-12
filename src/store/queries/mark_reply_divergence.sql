UPDATE iris_reply_outbox SET payload_divergence_seen = 1
WHERE scope = 'twentyq' AND message_id = ?1 AND phase = ?2 AND ordinal = ?3
