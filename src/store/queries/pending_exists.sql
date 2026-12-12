SELECT EXISTS (
    SELECT 1 FROM game_pending_messages
    WHERE chat_id = ?1 AND claim_status IN ('queued', 'claimed')
      AND (expires_at > ?2 OR (claim_status = 'claimed' AND continuation_token IS DISTINCT FROM claim_token))
)
