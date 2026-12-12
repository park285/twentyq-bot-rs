CREATE TABLE queue_counts (
    worker TEXT NOT NULL,
    status TEXT NOT NULL,
    total INTEGER NOT NULL CHECK (total >= 0),
    PRIMARY KEY (worker, status)
) STRICT, WITHOUT ROWID;

CREATE INDEX pending_dead_expiry ON game_pending_messages(expires_at) WHERE claim_status = 'dead';

INSERT INTO queue_counts SELECT 'webhook_inbox', status, count(*) FROM iris_webhook_inbox GROUP BY status;

CREATE TRIGGER webhook_inbox_insert AFTER INSERT ON iris_webhook_inbox
BEGIN
    INSERT INTO queue_counts VALUES ('webhook_inbox', NEW.status, 1)
    ON CONFLICT(worker, status) DO UPDATE SET total = total + 1;
END;

CREATE TRIGGER webhook_inbox_transition AFTER UPDATE OF status ON iris_webhook_inbox
WHEN OLD.status <> NEW.status
BEGIN
    UPDATE queue_counts SET total = total - 1 WHERE worker = 'webhook_inbox' AND status = OLD.status;
    INSERT INTO queue_counts VALUES ('webhook_inbox', NEW.status, 1)
    ON CONFLICT(worker, status) DO UPDATE SET total = total + 1;
END;

CREATE TRIGGER webhook_inbox_delete AFTER DELETE ON iris_webhook_inbox
BEGIN
    UPDATE queue_counts SET total = total - 1 WHERE worker = 'webhook_inbox' AND status = OLD.status;
END;

INSERT INTO queue_counts SELECT 'reply_outbox', status, count(*) FROM iris_reply_outbox GROUP BY status;

CREATE TRIGGER reply_outbox_insert AFTER INSERT ON iris_reply_outbox
BEGIN
    INSERT INTO queue_counts VALUES ('reply_outbox', NEW.status, 1)
    ON CONFLICT(worker, status) DO UPDATE SET total = total + 1;
END;

CREATE TRIGGER reply_outbox_transition AFTER UPDATE OF status ON iris_reply_outbox
WHEN OLD.status <> NEW.status
BEGIN
    UPDATE queue_counts SET total = total - 1 WHERE worker = 'reply_outbox' AND status = OLD.status;
    INSERT INTO queue_counts VALUES ('reply_outbox', NEW.status, 1)
    ON CONFLICT(worker, status) DO UPDATE SET total = total + 1;
END;

CREATE TRIGGER reply_outbox_delete AFTER DELETE ON iris_reply_outbox
BEGIN
    UPDATE queue_counts SET total = total - 1 WHERE worker = 'reply_outbox' AND status = OLD.status;
END;

DROP INDEX inbox_terminal;
CREATE INDEX inbox_terminal_completed ON iris_webhook_inbox(terminal_at, id) WHERE status = 'completed';
CREATE INDEX inbox_terminal_review ON iris_webhook_inbox(terminal_at, id) WHERE status = 'manual_review';
