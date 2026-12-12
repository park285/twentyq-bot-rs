UPDATE game_pending_messages SET expires_at = ?2
WHERE chat_id = ?1 AND claim_status IN ('queued', 'claimed')
  AND (claim_status = 'queued' OR continuation_token = claim_token)
