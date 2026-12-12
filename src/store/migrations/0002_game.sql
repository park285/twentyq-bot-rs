CREATE TABLE game_runtime_sessions (
    game TEXT NOT NULL CHECK (game = 'twentyq'),
    chat_id TEXT NOT NULL,
    secret TEXT NOT NULL CHECK (json_valid(secret) AND json_type(secret) = 'object'),
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (game, chat_id)
) STRICT;

CREATE INDEX session_expiration ON game_runtime_sessions(expires_at, chat_id);

CREATE TABLE game_runtime_categories (
    game TEXT NOT NULL CHECK (game = 'twentyq'),
    chat_id TEXT NOT NULL,
    category TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (game, chat_id)
) STRICT, WITHOUT ROWID;

CREATE TABLE game_runtime_hint_counts (
    game TEXT NOT NULL CHECK (game = 'twentyq'),
    chat_id TEXT NOT NULL,
    count INTEGER NOT NULL CHECK (count >= 0),
    expires_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (game, chat_id)
) STRICT, WITHOUT ROWID;

CREATE TABLE game_runtime_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    game TEXT NOT NULL CHECK (game = 'twentyq'),
    chat_id TEXT NOT NULL,
    item TEXT NOT NULL CHECK (json_valid(item) AND json_type(item) = 'object'),
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;

CREATE INDEX history_order ON game_runtime_history(chat_id, id);
CREATE INDEX history_expiration ON game_runtime_history(expires_at);

CREATE TABLE game_runtime_players (
    game TEXT NOT NULL CHECK (game = 'twentyq'),
    chat_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    sender TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (game, chat_id, user_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX player_by_nickname ON game_runtime_players(game, chat_id, lower(trim(sender)), updated_at DESC, user_id);
CREATE INDEX players_expiration ON game_runtime_players(expires_at);

CREATE TABLE game_runtime_wrong_guesses (
    game TEXT NOT NULL CHECK (game = 'twentyq'),
    chat_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    guess TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (game, chat_id, user_id, guess)
) STRICT;

CREATE INDEX wrong_guesses_by_scope ON game_runtime_wrong_guesses(game, chat_id, guess);
CREATE INDEX wrong_guesses_expiration ON game_runtime_wrong_guesses(expires_at);

CREATE TABLE game_runtime_surrender_votes (
    game TEXT NOT NULL CHECK (game = 'twentyq'),
    chat_id TEXT NOT NULL,
    vote TEXT NOT NULL CHECK (json_valid(vote) AND json_type(vote) = 'object'),
    expires_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (game, chat_id)
) STRICT;

CREATE TABLE game_runtime_judge_consensus (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    game TEXT NOT NULL CHECK (game = 'twentyq'),
    chat_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    target TEXT NOT NULL,
    guess TEXT NOT NULL,
    result TEXT NOT NULL,
    raw_text TEXT NOT NULL,
    consensus TEXT NOT NULL CHECK (json_valid(consensus)),
    votes TEXT NOT NULL CHECK (json_valid(votes)),
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;

CREATE INDEX judges_scope ON game_runtime_judge_consensus(chat_id, id);
CREATE INDEX judges_expiration ON game_runtime_judge_consensus(expires_at);

CREATE TABLE game_runtime_topic_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    game TEXT NOT NULL CHECK (game = 'twentyq'),
    chat_id TEXT NOT NULL,
    scope TEXT NOT NULL,
    category TEXT NOT NULL,
    topic TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;

CREATE INDEX topic_recent ON game_runtime_topic_history(chat_id, scope, category, created_at DESC, id DESC);
CREATE INDEX topic_expiration ON game_runtime_topic_history(expires_at);

CREATE TABLE game_rate_limits (
    game TEXT NOT NULL CHECK (game = 'twentyq'),
    chat_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    bucket TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    PRIMARY KEY (game, chat_id, user_id, bucket)
) STRICT, WITHOUT ROWID;

CREATE INDEX rate_expiration ON game_rate_limits(expires_at);

CREATE TABLE game_synonyms (
    game TEXT NOT NULL,
    alias TEXT NOT NULL,
    canonical TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (game, alias)
) STRICT, WITHOUT ROWID;
