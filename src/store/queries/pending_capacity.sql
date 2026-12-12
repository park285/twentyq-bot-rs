SELECT count(*), count(*) FILTER (WHERE user_id = ?2)
FROM game_pending_messages
WHERE chat_id = ?1 AND claim_status IN ('queued', 'claimed')
  AND (claim_status = 'queued' OR continuation_token = claim_token)
