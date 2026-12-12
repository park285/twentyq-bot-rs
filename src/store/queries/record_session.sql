INSERT INTO game_sessions(session_id, chat_id, category, target, result, participant_count, question_count, hint_count, completed_at, created_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
ON CONFLICT (session_id) DO NOTHING
