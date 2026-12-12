UPDATE iris_webhook_inbox SET lease_until = ?4, available_at = ?4, updated_at = ?3
WHERE id = ?1 AND claim_token = ?2 AND status = 'processing' AND lease_until > ?3
