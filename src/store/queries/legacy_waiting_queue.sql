SELECT user_id, payload
FROM game_pending_messages
WHERE game = 'twentyq' AND chat_id = ?1
  AND claim_status = 'claimed' AND payload ->> 'messageId' = ?2
LIMIT 2
