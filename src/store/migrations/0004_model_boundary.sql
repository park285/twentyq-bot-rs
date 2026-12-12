ALTER TABLE iris_webhook_inbox ADD COLUMN model_started INTEGER NOT NULL DEFAULT 0 CHECK (model_started IN (0, 1));
ALTER TABLE game_pending_messages ADD COLUMN model_started INTEGER NOT NULL DEFAULT 0 CHECK (model_started IN (0, 1));
