SELECT id, chat_id, payload, claim_token FROM game_pending_messages
WHERE claim_status IN ('queued','claimed')
