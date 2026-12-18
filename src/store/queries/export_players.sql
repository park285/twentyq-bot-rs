SELECT l.question_count, l.wrong_guess_count, l.target, l.category, l.result, l.hint_count,
       l.chat_id = s.chat_id
FROM game_logs l JOIN game_sessions s USING(session_id)
WHERE l.session_id = ?1
ORDER BY l.user_id
