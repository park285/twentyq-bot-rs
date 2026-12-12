INSERT INTO user_stats(id, chat_id, user_id, total_games_started, created_at, updated_at)
VALUES (?1, ?2, ?3, 1, ?4, ?4)
ON CONFLICT (chat_id, user_id) DO UPDATE SET
    total_games_started = total_games_started + 1, updated_at = excluded.updated_at, version = version + 1
