UPDATE iris_webhook_inbox
SET status = 'completed', claim_token = NULL, lease_until = NULL,
    terminal_at = ?3, updated_at = ?3, terminal_reason = ?4, payload = '{}'
WHERE id = ?1 AND claim_token = ?2 AND status = 'processing' AND lease_until > ?3
  AND message_id = ?5 AND ordering_key = ?6
