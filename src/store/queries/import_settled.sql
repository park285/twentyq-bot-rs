SELECT NOT EXISTS (SELECT 1 FROM iris_webhook_inbox WHERE status = 'processing')
    AND NOT EXISTS (SELECT 1 FROM game_pending_messages
        WHERE claim_status = 'claimed' AND (continuation_token IS DISTINCT FROM claim_token OR lease_until > ?1))
    AND NOT EXISTS (SELECT 1 FROM iris_reply_outbox WHERE lease_until > ?1)
