UPDATE iris_reply_outbox SET payload = ?2 WHERE id = ?1 AND payload IS NOT NULL
