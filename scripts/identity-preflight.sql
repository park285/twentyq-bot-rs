WITH
preconditions(issue) AS (
    SELECT 'invalid_cutover_ms' WHERE typeof(:cutover_ms) <> 'integer' OR :cutover_ms <= 0
    UNION ALL
    SELECT 'expected_schema_12' WHERE NOT (
        (SELECT count(*) = 12 AND max(version) = 12 FROM sqlitedb_migrations)
        AND EXISTS (SELECT 1 FROM sqlitedb_migrations WHERE version = 12 AND name = '0012_waiting_admission.sql')
        AND EXISTS (SELECT 1 FROM twentyq_state_origin WHERE singleton = 1)
        AND NOT EXISTS (SELECT 1 FROM sqlite_schema WHERE name = 'game_reply_media')
    )
),
runtime_rows AS (
    SELECT chat_id, expires_at FROM game_runtime_sessions
    UNION ALL SELECT chat_id, expires_at FROM game_runtime_categories
    UNION ALL SELECT chat_id, expires_at FROM game_runtime_hint_counts
    UNION ALL SELECT chat_id, expires_at FROM game_runtime_history
    UNION ALL SELECT chat_id, expires_at FROM game_runtime_players
    UNION ALL SELECT chat_id, expires_at FROM game_runtime_wrong_guesses
    UNION ALL SELECT chat_id, expires_at FROM game_runtime_surrender_votes
    UNION ALL SELECT chat_id, expires_at FROM game_runtime_judge_consensus
    UNION ALL SELECT chat_id, expires_at FROM game_runtime_topic_history
    UNION ALL SELECT chat_id, expires_at FROM game_rate_limits
),
live_keys AS (
    SELECT DISTINCT chat_id FROM runtime_rows
    WHERE expires_at > :cutover_ms AND chat_id GLOB 'roomthread:*'
),
literal_rooms AS (
    SELECT chat_id, rtrim(chat_id, char(9,10,11,12,13,32,133,160,5760,8192,8193,8194,8195,8196,8197,
                                      8198,8199,8200,8201,8202,8232,8233,8239,8287,12288)) AS room
    FROM live_keys WHERE chat_id NOT GLOB 'roomthread:v1:*'
),
runtime_targets AS (
    SELECT chat_id, 'roomthread:v2:' || octet_length(room) || ':' || room || ':' AS target
    FROM literal_rooms
),
players AS (
    SELECT rowid AS source_row, 'player:v3:' || octet_length(chat_id) || ':' || chat_id || ':' || user_id AS target
    FROM user_stats
),
pending AS (
    SELECT chat_id, user_id, claim_status, payload ->> 'roomId' AS room, payload ->> 'threadId' AS thread
    FROM game_pending_messages
    WHERE claim_status IN ('queued', 'claimed') AND chat_id GLOB 'roomthread:*'
      AND json_type(payload, '$.roomId') = 'text'
      AND coalesce(json_type(payload, '$.threadId'), 'null') IN ('null', 'text')
),
pending_targets AS (
    SELECT chat_id, user_id, claim_status,
           'roomthread:v2:' || octet_length(room) || ':' || room || ':' || coalesce(thread, '') AS target
    FROM pending
    WHERE (room = chat_id AND coalesce(thread, '') = '')
       OR (chat_id GLOB 'roomthread:v1:*' AND room <> '' AND thread <> '')
),
findings(severity, issue, groups_affected) AS (
    SELECT 'stop', 'runtime_owner_required', count(*) FROM live_keys WHERE chat_id GLOB 'roomthread:v1:*'
    UNION ALL
    SELECT 'stop', 'runtime_target_collision', count(*) FROM (
        SELECT target FROM runtime_targets GROUP BY target HAVING count(*) > 1
    )
    UNION ALL
    SELECT 'stop', 'player_target_collision', count(*) FROM (
        SELECT target FROM players GROUP BY target HAVING count(*) > 1
    )
    UNION ALL
    SELECT 'stop', 'player_staging_overlap', count(*) FROM user_stats AS source
    JOIN user_stats AS other ON other.id = char(0) || source.rowid AND other.rowid <> source.rowid
    UNION ALL
    SELECT 'review', 'player_id_reassigned', count(*) FROM players AS p
    JOIN user_stats AS other ON other.id = p.target AND other.rowid <> p.source_row
    UNION ALL
    SELECT 'review', 'runtime_id_reassigned', count(*) FROM runtime_targets AS r
    JOIN live_keys AS other ON other.chat_id = r.target AND other.chat_id <> r.chat_id
    UNION ALL
    SELECT 'review', 'pending_shared_key', count(*) FROM (
        SELECT chat_id FROM pending_targets GROUP BY chat_id HAVING min(target) <> max(target)
    )
    UNION ALL
    SELECT 'review', 'queued_user_overlap', count(*) FROM (
        SELECT target, user_id FROM pending_targets WHERE claim_status = 'queued'
        GROUP BY target, user_id HAVING count(*) > 1
    )
    UNION ALL
    SELECT 'review', 'inbox_shared_key', count(*) FROM (
        SELECT ordering_key FROM iris_webhook_inbox
        WHERE status IN ('pending', 'processing') AND json_type(payload, '$.room') = 'text'
        GROUP BY ordering_key HAVING min(payload ->> 'room') <> max(payload ->> 'room')
    )
)
SELECT 'stop' AS severity, issue, 1 AS groups_affected FROM preconditions
UNION ALL
SELECT severity, issue, groups_affected FROM findings
WHERE groups_affected > 0 AND NOT EXISTS (SELECT 1 FROM preconditions)
ORDER BY severity DESC, issue;
