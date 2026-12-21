ALTER TABLE twentyq_state_origin ADD COLUMN scope_keys_checked INTEGER NOT NULL DEFAULT 1 CHECK (scope_keys_checked IN (0, 1));
ALTER TABLE twentyq_state_origin ADD COLUMN legacy_receipts_through INTEGER;
UPDATE twentyq_state_origin SET scope_keys_checked = 0,
    legacy_receipts_through = CASE WHEN legacy_receipts THEN (
        SELECT max(stamp) FROM (
            SELECT max(recorded_at) AS stamp FROM game_completion_stats_events
            UNION ALL SELECT max(recorded_at) FROM game_completion_analytics_events
            UNION ALL SELECT max(completed_at) FROM game_sessions
            UNION ALL SELECT max(completed_at) FROM game_logs
        )
    ) END;
ALTER TABLE twentyq_state_origin DROP COLUMN legacy_receipts;
