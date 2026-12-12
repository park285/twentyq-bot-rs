CREATE INDEX admin_sessions ON game_runtime_sessions(updated_at DESC, chat_id);
CREATE INDEX room_archive ON game_sessions(chat_id, completed_at DESC, id DESC);
CREATE INDEX game_categories ON game_sessions(category,result);
CREATE INDEX participants ON game_logs(user_id);
CREATE INDEX leaderboard ON user_stats(
    total_games_completed DESC, best_score_question_count IS NULL, best_score_question_count, chat_id, user_id
);
CREATE INDEX recent_names ON user_nickname_map(last_seen_at DESC, id DESC);
CREATE INDEX recent_audits ON audit_logs(created_at DESC, id DESC);
CREATE INDEX recent_refunds ON refund_logs(created_at DESC, id DESC);
CREATE INDEX synonyms_by_name ON game_synonyms(game, canonical, alias);
