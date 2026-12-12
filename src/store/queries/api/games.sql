SELECT session_id, chat_id, category, target, result, participant_count, question_count, hint_count, completed_at
FROM game_sessions ORDER BY completed_at DESC, id DESC LIMIT ?1 OFFSET ?2
