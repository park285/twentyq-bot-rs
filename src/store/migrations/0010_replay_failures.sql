CREATE TABLE game_replay_failures (
    id INTEGER PRIMARY KEY,
    failure TEXT NOT NULL CHECK (json_valid(failure) AND json_type(failure) = 'object'),
    expires_at INTEGER NOT NULL
) STRICT;

CREATE INDEX replay_failure_expiration ON game_replay_failures(expires_at);
