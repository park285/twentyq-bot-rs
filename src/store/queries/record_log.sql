INSERT INTO game_logs(session_id, chat_id, user_id, sender, category, question_count, hint_count, wrong_guess_count, result, target, completed_at, created_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)
ON CONFLICT (session_id, user_id) DO NOTHING
