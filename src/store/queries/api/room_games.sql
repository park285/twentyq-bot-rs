SELECT session_id, chat_id, category, target, result, participant_count, question_count, hint_count, completed_at
FROM game_sessions WHERE chat_id = ?1 ORDER BY completed_at DESC, id DESC LIMIT ?2 OFFSET ?3
