UPDATE iris_webhook_inbox
SET status = 'processing', claim_token = ?2, lease_until = ?3, available_at = ?3,
    attempts = iif(attempts < 4294967296, attempts + 1, attempts), updated_at = ?1
WHERE id = ?4
RETURNING id, ordering_key, message_id, payload, attempts, model_started, created_at, legacy_if
