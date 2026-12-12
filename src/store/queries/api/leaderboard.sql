SELECT chat_id, user_id, total_games_completed, best_score_question_count, best_score_target,
       coalesce(1.0 * (total_games_completed - total_surrenders) / nullif(total_games_completed,0), 0.0)
FROM user_stats
ORDER BY total_games_completed DESC, best_score_question_count IS NULL, best_score_question_count, chat_id, user_id
LIMIT ?1 OFFSET ?2
