ALTER TABLE twentyq_state_origin ADD COLUMN binary_storage INTEGER NOT NULL DEFAULT 1 CHECK (binary_storage IN (0, 1));
ALTER TABLE twentyq_state_origin ADD COLUMN legacy_receipts INTEGER NOT NULL DEFAULT 0 CHECK (legacy_receipts IN (0, 1));
UPDATE twentyq_state_origin SET binary_storage = 0,
    legacy_receipts = EXISTS (SELECT 1 FROM game_completion_analytics_events)
        OR EXISTS (SELECT 1 FROM game_completion_stats_events)
        OR EXISTS (SELECT 1 FROM game_sessions) OR EXISTS (SELECT 1 FROM game_logs);

CREATE TABLE game_reply_media (
    reply_id INTEGER PRIMARY KEY REFERENCES iris_reply_outbox(id) ON DELETE CASCADE,
    data BLOB NOT NULL CHECK (length(data) > 0),
    migrated_payload_hash TEXT CHECK (length(migrated_payload_hash) = 64 AND migrated_payload_hash NOT GLOB '*[^0-9a-f]*')
) STRICT;

CREATE TRIGGER game_reply_media_release
AFTER UPDATE OF payload ON iris_reply_outbox
WHEN NEW.payload IS NULL AND OLD.payload IS NOT NULL
BEGIN
    DELETE FROM game_reply_media WHERE reply_id = OLD.id;
END;
