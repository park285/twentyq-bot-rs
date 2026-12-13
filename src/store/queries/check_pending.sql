SELECT chat_id, user_id, payload FROM game_pending_messages WHERE claim_status IN ('queued', 'claimed')
