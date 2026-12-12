CREATE TABLE user_stats (
    id TEXT PRIMARY KEY,
    chat_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    total_games_started INTEGER NOT NULL DEFAULT 0 CHECK (total_games_started >= 0),
    total_games_completed INTEGER NOT NULL DEFAULT 0 CHECK (total_games_completed >= 0),
    total_surrenders INTEGER NOT NULL DEFAULT 0 CHECK (total_surrenders >= 0),
    total_questions_asked INTEGER NOT NULL DEFAULT 0 CHECK (total_questions_asked >= 0),
    total_hints_used INTEGER NOT NULL DEFAULT 0 CHECK (total_hints_used >= 0),
    total_wrong_guesses INTEGER NOT NULL DEFAULT 0 CHECK (total_wrong_guesses >= 0),
    best_score_question_count INTEGER CHECK (best_score_question_count >= 0),
    best_score_wrong_guess_count INTEGER CHECK (best_score_wrong_guess_count >= 0),
    best_score_target TEXT,
    best_score_category TEXT,
    best_score_achieved_at INTEGER,
    category_stats_json TEXT CHECK (category_stats_json IS NULL OR json_valid(category_stats_json)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    version INTEGER NOT NULL DEFAULT 0,
    UNIQUE (chat_id, user_id),
    CONSTRAINT completed_within_started CHECK (total_games_completed <= total_games_started),
    CONSTRAINT complete_best_score CHECK (
        ((best_score_question_count IS NOT NULL) + (best_score_wrong_guess_count IS NOT NULL) +
         (best_score_target IS NOT NULL) + (best_score_category IS NOT NULL) +
         (best_score_achieved_at IS NOT NULL)) IN (0, 5)
    )
) STRICT;

CREATE INDEX user_stats_updated ON user_stats(updated_at DESC, id DESC);

CREATE TABLE user_nickname_map (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    chat_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    last_sender TEXT NOT NULL,
    last_seen_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (chat_id, user_id)
) STRICT;

CREATE INDEX nickname_lookup ON user_nickname_map(chat_id, lower(trim(last_sender)), last_seen_at DESC, user_id);

CREATE TABLE game_sessions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL UNIQUE,
    chat_id TEXT NOT NULL,
    category TEXT NOT NULL,
    target TEXT NOT NULL,
    result TEXT NOT NULL CHECK (result IN ('CORRECT', 'SURRENDER')),
    participant_count INTEGER NOT NULL CHECK (participant_count > 0),
    question_count INTEGER NOT NULL CHECK (question_count >= 0),
    hint_count INTEGER NOT NULL CHECK (hint_count >= 0),
    completed_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;

CREATE INDEX sessions_room_stats ON game_sessions(chat_id, completed_at, result);
CREATE INDEX sessions_completed ON game_sessions(completed_at);

CREATE TABLE game_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    chat_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    sender TEXT NOT NULL,
    category TEXT NOT NULL,
    question_count INTEGER NOT NULL CHECK (question_count >= 0),
    hint_count INTEGER NOT NULL CHECK (hint_count >= 0),
    wrong_guess_count INTEGER NOT NULL CHECK (wrong_guess_count >= 0),
    result TEXT NOT NULL CHECK (result IN ('CORRECT', 'SURRENDER')),
    target TEXT,
    completed_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    session_id TEXT NOT NULL CHECK (length(session_id) > 0 AND session_id = trim(session_id)),
    UNIQUE (session_id, user_id)
) STRICT;

CREATE INDEX logs_activity ON game_logs(chat_id, completed_at, sender);
CREATE INDEX logs_player ON game_logs(chat_id, user_id, category);
CREATE INDEX logs_completed ON game_logs(completed_at);

CREATE TABLE game_completion_stats_events (
    session_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    payload_hash TEXT NOT NULL CHECK (length(payload_hash) = 64 AND payload_hash NOT GLOB '*[^0-9a-f]*'),
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, user_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX stats_expiration ON game_completion_stats_events(recorded_at);

CREATE TABLE game_completion_analytics_events (
    session_id TEXT PRIMARY KEY,
    session_payload_hash TEXT NOT NULL CHECK (length(session_payload_hash) = 64 AND session_payload_hash NOT GLOB '*[^0-9a-f]*'),
    logs_payload_hash TEXT NOT NULL CHECK (length(logs_payload_hash) = 64 AND logs_payload_hash NOT GLOB '*[^0-9a-f]*'),
    recorded_at INTEGER NOT NULL
) STRICT;

CREATE INDEX analytics_expiration ON game_completion_analytics_events(recorded_at);

CREATE TABLE audit_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    question_index INTEGER NOT NULL,
    verdict TEXT NOT NULL,
    reason TEXT NOT NULL,
    admin_user_id TEXT NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;

CREATE TABLE refund_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    admin_user_id TEXT NOT NULL,
    reason TEXT NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;
