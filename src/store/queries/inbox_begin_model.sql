UPDATE iris_webhook_inbox SET model_started = 1, updated_at = ?3
WHERE id = ?1 AND status = 'processing' AND claim_token = ?2 AND lease_until > ?3 AND model_started = 0
