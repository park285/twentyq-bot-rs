UPDATE iris_webhook_inbox
SET status = 'manual_review', claim_token = NULL, lease_until = NULL,
    terminal_at = ?3, updated_at = ?3, terminal_reason = ?4
WHERE id = ?1 AND claim_token = ?2 AND status = 'processing' AND lease_until > ?3
