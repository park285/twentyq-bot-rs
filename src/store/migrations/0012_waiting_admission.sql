CREATE TABLE game_waiting_admission (
    reply_id INTEGER PRIMARY KEY REFERENCES iris_reply_outbox(id) ON DELETE CASCADE,
    binding TEXT NOT NULL CHECK (length(binding) = 64 AND binding NOT GLOB '*[^0-9a-f]*'),
    chunks INTEGER NOT NULL CHECK (chunks > 0)
) STRICT;
