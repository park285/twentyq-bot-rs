UPDATE user_stats SET
    best_score_question_count = ?3, best_score_wrong_guess_count = ?4, best_score_target = ?5,
    best_score_category = ?6, best_score_achieved_at = ?7
WHERE chat_id = ?1 AND user_id = ?2 AND (best_score_question_count IS NULL OR best_score_question_count > ?3)
