SELECT ordering_key, payload, message_id, claim_token FROM iris_webhook_inbox
WHERE status IN ('pending','processing') AND payload <> '{}'
