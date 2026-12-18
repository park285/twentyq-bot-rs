CREATE TABLE game_replay_transcripts (
    session_id TEXT PRIMARY KEY REFERENCES game_sessions(session_id) ON DELETE CASCADE,
    transcript TEXT NOT NULL CHECK (json_valid(transcript) AND json_type(transcript) = 'object'),
    expires_at INTEGER NOT NULL
) STRICT;

CREATE INDEX replay_expiration ON game_replay_transcripts(expires_at);
