DELETE FROM game_runtime_judge_consensus WHERE chat_id = ?1;
DELETE FROM game_runtime_topic_history WHERE chat_id = ?1;
DELETE FROM game_rate_limits WHERE game = 'twentyq' AND chat_id = ?1;
DELETE FROM game_pending_messages WHERE game = 'twentyq' AND chat_id = ?1 AND id IS DISTINCT FROM ?2;
