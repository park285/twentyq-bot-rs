SELECT session_id, chat_id, category, target, result, participant_count, question_count, hint_count, completed_at
FROM game_sessions WHERE session_id = ?1
