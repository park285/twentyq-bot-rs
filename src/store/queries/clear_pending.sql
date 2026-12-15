DELETE FROM game_pending_messages WHERE game = 'twentyq' AND chat_id = ?1 AND claim_status IN ('queued', 'claimed') AND model_started = 0
