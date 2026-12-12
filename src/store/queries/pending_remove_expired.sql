DELETE FROM game_pending_messages
WHERE chat_id = ?1 AND claim_status IN ('queued', 'claimed') AND expires_at <= ?2
  AND (claim_status = 'queued' OR continuation_token = claim_token)
