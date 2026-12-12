DELETE FROM game_runtime_sessions WHERE game = 'twentyq' AND chat_id = ?1;
DELETE FROM game_runtime_categories WHERE game = 'twentyq' AND chat_id = ?1;
DELETE FROM game_runtime_players WHERE game = 'twentyq' AND chat_id = ?1;
DELETE FROM game_runtime_history WHERE chat_id = ?1;
DELETE FROM game_runtime_hint_counts WHERE game = 'twentyq' AND chat_id = ?1;
DELETE FROM game_runtime_wrong_guesses WHERE game = 'twentyq' AND chat_id = ?1;
DELETE FROM game_runtime_surrender_votes WHERE game = 'twentyq' AND chat_id = ?1;
