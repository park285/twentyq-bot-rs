SELECT chat_id FROM game_runtime_sessions WHERE chat_id GLOB 'roomthread:*'
UNION
SELECT chat_id FROM game_runtime_categories WHERE chat_id GLOB 'roomthread:*'
UNION
SELECT chat_id FROM game_runtime_hint_counts WHERE chat_id GLOB 'roomthread:*'
UNION
SELECT chat_id FROM game_runtime_history WHERE chat_id GLOB 'roomthread:*'
UNION
SELECT chat_id FROM game_runtime_players WHERE chat_id GLOB 'roomthread:*'
UNION
SELECT chat_id FROM game_runtime_wrong_guesses WHERE chat_id GLOB 'roomthread:*'
UNION
SELECT chat_id FROM game_runtime_surrender_votes WHERE chat_id GLOB 'roomthread:*'
UNION
SELECT chat_id FROM game_runtime_judge_consensus WHERE chat_id GLOB 'roomthread:*'
UNION
SELECT chat_id FROM game_runtime_topic_history WHERE chat_id GLOB 'roomthread:*'
UNION
SELECT chat_id FROM game_rate_limits WHERE chat_id GLOB 'roomthread:*'
UNION
SELECT chat_id FROM game_pending_messages WHERE chat_id GLOB 'roomthread:*'
