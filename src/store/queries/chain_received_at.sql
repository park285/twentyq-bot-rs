SELECT created_at FROM iris_webhook_inbox
WHERE scope = 'twentyq' AND message_id = ?1 AND ordering_key = ?2
  AND status = 'completed' AND created_at <= ?3
