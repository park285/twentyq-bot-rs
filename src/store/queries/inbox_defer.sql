UPDATE iris_webhook_inbox
SET status = 'pending', claim_token = NULL, lease_until = NULL,
    attempts = attempts - 1, available_at = ?4, updated_at = ?3
WHERE id = ?1 AND claim_token = ?2 AND status = 'processing' AND lease_until > ?3 AND attempts > 0
