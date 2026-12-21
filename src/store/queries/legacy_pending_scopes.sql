SELECT id, chat_id, payload, claim_token FROM game_pending_messages
WHERE chat_id GLOB 'roomthread:*' OR claim_status IN ('queued','claimed')
