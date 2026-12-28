SELECT binary_storage = 0
    OR scope_keys_checked = 0
    OR EXISTS (SELECT 1 FROM iris_webhook_inbox WHERE legacy_if = 1 AND status IN ('pending', 'processing'))
    OR EXISTS (SELECT 1 FROM game_pending_messages WHERE claim_status IN ('queued', 'claimed'))
    OR EXISTS (SELECT 1 FROM iris_reply_outbox WHERE payload IS NOT NULL AND json_type(payload, '$.image') IS NOT NULL)
    OR EXISTS (SELECT 1 FROM twentyq_synonym_keys WHERE canonical_key IS NULL)
FROM twentyq_state_origin WHERE singleton = 1
