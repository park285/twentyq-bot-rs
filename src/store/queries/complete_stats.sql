INSERT INTO user_stats (
    id, chat_id, user_id, total_games_started, total_games_completed,
    total_surrenders, total_questions_asked, total_hints_used, total_wrong_guesses,
    category_stats_json, created_at, updated_at
)
VALUES (?1, ?2, ?3, 1, 1, ?4, ?5, ?6, ?7, json_set('{}', ?10, json(?8)), ?9, ?9)
ON CONFLICT (chat_id, user_id) DO UPDATE SET
    total_games_started = max(total_games_started, total_games_completed + 1),
    total_games_completed = total_games_completed + 1,
    total_surrenders = total_surrenders + excluded.total_surrenders,
    total_questions_asked = total_questions_asked + excluded.total_questions_asked,
    total_hints_used = total_hints_used + excluded.total_hints_used,
    total_wrong_guesses = total_wrong_guesses + excluded.total_wrong_guesses,
    category_stats_json = json_set(
        coalesce(user_stats.category_stats_json, '{}'),
        ?10 || '.gamesCompleted', json_extract(?8, '$.gamesCompleted'),
        ?10 || '.surrenders', json_extract(?8, '$.surrenders'),
        ?10 || '.questionsAsked', json_extract(?8, '$.questionsAsked'),
        ?10 || '.hintsUsed', json_extract(?8, '$.hintsUsed'),
        ?10 || '.bestQuestionCount', json_extract(?8, '$.bestQuestionCount'),
        ?10 || '.bestTarget', json_extract(?8, '$.bestTarget')
    ),
    updated_at = excluded.updated_at,
    version = version + 1
