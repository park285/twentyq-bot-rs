ALTER TABLE iris_webhook_inbox ADD COLUMN legacy_if INTEGER NOT NULL DEFAULT 0 CHECK (legacy_if IN (0, 1));

UPDATE iris_webhook_inbox SET legacy_if = 1 WHERE status IN ('pending', 'processing');
