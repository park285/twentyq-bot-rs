SELECT EXISTS (SELECT 1 FROM iris_webhook_inbox
               WHERE status IN ('pending','processing') AND attempts >= ?1)
    OR EXISTS (SELECT 1 FROM game_pending_messages
               WHERE claim_status = 'claimed' AND claim_attempts >= ?1
                 AND continuation_token IS DISTINCT FROM claim_token)
