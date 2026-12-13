SELECT 1 FROM iris_webhook_inbox
WHERE id = ?1 AND status = 'processing' AND claim_token = ?2 AND lease_until > ?3 AND model_started = 1
