DELETE FROM game_runtime_sessions WHERE rowid IN (
    SELECT rowid FROM game_runtime_sessions
    WHERE game = 'twentyq' AND chat_id GLOB 'roomthread:*' AND expires_at <= ?1 LIMIT ?2
);
DELETE FROM game_runtime_categories WHERE game = 'twentyq' AND chat_id IN (
    SELECT chat_id FROM game_runtime_categories
    WHERE game = 'twentyq' AND chat_id GLOB 'roomthread:*' AND expires_at <= ?1 LIMIT ?2
);
DELETE FROM game_runtime_hint_counts WHERE game = 'twentyq' AND chat_id IN (
    SELECT chat_id FROM game_runtime_hint_counts
    WHERE game = 'twentyq' AND chat_id GLOB 'roomthread:*' AND expires_at <= ?1 LIMIT ?2
);
DELETE FROM game_runtime_history WHERE id IN (
    SELECT id FROM game_runtime_history
    WHERE chat_id GLOB 'roomthread:*' AND expires_at <= ?1 LIMIT ?2
);
DELETE FROM game_runtime_players
WHERE game = 'twentyq' AND chat_id GLOB 'roomthread:*' AND (chat_id, user_id) IN (
    SELECT chat_id, user_id FROM game_runtime_players
    WHERE game = 'twentyq' AND chat_id GLOB 'roomthread:*' AND expires_at <= ?1 LIMIT ?2
);
DELETE FROM game_runtime_wrong_guesses WHERE rowid IN (
    SELECT rowid FROM game_runtime_wrong_guesses
    WHERE game = 'twentyq' AND chat_id GLOB 'roomthread:*' AND expires_at <= ?1 LIMIT ?2
);
DELETE FROM game_runtime_surrender_votes WHERE rowid IN (
    SELECT rowid FROM game_runtime_surrender_votes
    WHERE game = 'twentyq' AND chat_id GLOB 'roomthread:*' AND expires_at <= ?1 LIMIT ?2
);
DELETE FROM game_runtime_judge_consensus WHERE id IN (
    SELECT id FROM game_runtime_judge_consensus
    WHERE chat_id GLOB 'roomthread:*' AND expires_at <= ?1 LIMIT ?2
);
DELETE FROM game_runtime_topic_history WHERE id IN (
    SELECT id FROM game_runtime_topic_history
    WHERE chat_id GLOB 'roomthread:*' AND expires_at <= ?1 LIMIT ?2
);
DELETE FROM game_rate_limits
WHERE game = 'twentyq' AND chat_id GLOB 'roomthread:*' AND (chat_id, user_id, bucket) IN (
    SELECT chat_id, user_id, bucket FROM game_rate_limits
    WHERE game = 'twentyq' AND chat_id GLOB 'roomthread:*' AND expires_at <= ?1 LIMIT ?2
);
