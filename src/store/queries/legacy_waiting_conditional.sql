SELECT ordering_key, payload, TRUE AS legacy_if
FROM iris_webhook_inbox
WHERE scope = 'twentyq' AND message_id = ?1 AND status IN ('pending', 'processing')
