SELECT id, chat_id, user_id, total_games_started, total_games_completed, total_surrenders,
       total_questions_asked, total_hints_used, total_wrong_guesses,
       best_score_question_count, best_score_wrong_guess_count, best_score_target, best_score_category,
       best_score_achieved_at, category_stats_json, created_at, updated_at, version
FROM user_stats ORDER BY updated_at DESC, id DESC LIMIT ?1 OFFSET ?2
