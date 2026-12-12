CREATE TABLE twentyq_state_origin (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    disposition TEXT NOT NULL CHECK (disposition IN ('fresh', 'imported')),
    source_id TEXT,
    recorded_at INTEGER NOT NULL,
    CONSTRAINT origin_source CHECK (
        (disposition = 'fresh' AND source_id IS NULL) OR
        (disposition = 'imported' AND source_id IS NOT NULL AND length(trim(source_id)) > 0)
    )
) STRICT;

CREATE TABLE postgres_migrations (
    filename TEXT PRIMARY KEY,
    applied_at TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE iris_nonce (
    scope TEXT NOT NULL CHECK (scope = 'twentyq'),
    nonce_key TEXT NOT NULL CHECK (length(trim(nonce_key)) > 0),
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (scope, nonce_key)
) STRICT, WITHOUT ROWID;

CREATE INDEX nonce_expiration ON iris_nonce(expires_at);

CREATE TABLE iris_webhook_inbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    scope TEXT NOT NULL CHECK (scope = 'twentyq'),
    message_id TEXT NOT NULL CHECK (length(message_id) = 71 AND substr(message_id, 1, 7) = 'sha256:' AND substr(message_id, 8) NOT GLOB '*[^0-9a-f]*'),
    ordering_key TEXT NOT NULL CHECK (length(ordering_key) = 71 AND substr(ordering_key, 1, 7) = 'sha256:' AND substr(ordering_key, 8) NOT GLOB '*[^0-9a-f]*'),
    payload TEXT NOT NULL CHECK (json_valid(payload) AND json_type(payload) = 'object'),
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    available_at INTEGER NOT NULL,
    claim_token TEXT,
    lease_until INTEGER,
    terminal_at INTEGER,
    terminal_reason TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (scope, message_id),
    CONSTRAINT inbox_state CHECK (
        (status = 'pending' AND claim_token IS NULL AND lease_until IS NULL AND terminal_at IS NULL AND terminal_reason IS NULL) OR
        (status = 'processing' AND claim_token IS NOT NULL AND lease_until IS NOT NULL AND terminal_at IS NULL AND terminal_reason IS NULL) OR
        (status = 'completed' AND claim_token IS NULL AND lease_until IS NULL AND terminal_at IS NOT NULL AND
            (terminal_reason IS NULL OR terminal_reason IN ('invalid_payload', 'missing_content', 'missing_user_id'))) OR
        (status = 'manual_review' AND claim_token IS NULL AND lease_until IS NULL AND terminal_at IS NOT NULL AND
            terminal_reason IS NOT NULL AND terminal_reason IN ('callback_timeout_uncertain', 'attempts_exhausted_uncertain', 'completion_payload_conflict', 'inconsistent_identity'))
    )
) STRICT;

CREATE INDEX inbox_head ON iris_webhook_inbox(ordering_key, id)
    WHERE status IN ('pending', 'processing');
CREATE INDEX inbox_due ON iris_webhook_inbox(available_at, id)
    WHERE status IN ('pending', 'processing');
CREATE INDEX inbox_terminal ON iris_webhook_inbox(status, terminal_at, id)
    WHERE status IN ('completed', 'manual_review');

CREATE TABLE game_pending_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    game TEXT NOT NULL CHECK (game = 'twentyq'),
    chat_id TEXT NOT NULL CHECK (length(chat_id) > 0),
    user_id TEXT NOT NULL CHECK (length(user_id) > 0),
    payload TEXT NOT NULL CHECK (json_valid(payload) AND json_type(payload) = 'object'),
    enqueued_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    claim_status TEXT NOT NULL DEFAULT 'queued',
    claim_token TEXT,
    lease_until INTEGER,
    claim_attempts INTEGER NOT NULL DEFAULT 0,
    terminal_at INTEGER,
    terminal_reason TEXT,
    continuation_token TEXT,
    CONSTRAINT pending_state CHECK (
        (claim_status = 'queued' AND claim_token IS NULL AND lease_until IS NULL AND claim_attempts = 0 AND
            terminal_at IS NULL AND terminal_reason IS NULL AND continuation_token IS NULL) OR
        (claim_status = 'claimed' AND claim_token IS NOT NULL AND lease_until IS NOT NULL AND claim_attempts > 0 AND
            terminal_at IS NULL AND terminal_reason IS NULL) OR
        (claim_status = 'dead' AND claim_token IS NULL AND lease_until IS NULL AND claim_attempts > 0 AND
            terminal_at IS NOT NULL AND terminal_reason IS NOT NULL AND length(trim(terminal_reason)) > 0)
    )
) STRICT;

CREATE UNIQUE INDEX pending_queued_user ON game_pending_messages(game, chat_id, user_id)
    WHERE claim_status = 'queued';
CREATE INDEX pending_head ON game_pending_messages(chat_id, enqueued_at, id)
    WHERE claim_status IN ('queued', 'claimed');
CREATE INDEX pending_expiration ON game_pending_messages(expires_at, id);
CREATE INDEX pending_scope ON game_pending_messages(game, chat_id);
CREATE INDEX pending_terminal ON game_pending_messages(terminal_at, id) WHERE claim_status = 'dead';

CREATE TABLE scope_leases (
    ordering_key TEXT PRIMARY KEY,
    token TEXT NOT NULL,
    expires_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE INDEX scope_lease_expiration ON scope_leases(expires_at);

CREATE TABLE iris_reply_outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    scope TEXT NOT NULL CHECK (scope = 'twentyq'),
    message_id TEXT NOT NULL CHECK (length(trim(message_id)) > 0),
    phase TEXT NOT NULL CHECK (phase IN ('reply', 'notice', 'waiting', 'chain_reply', 'chain_notice', 'chain_waiting', 'queued_reply', 'queued_notice', 'queued_waiting', 'fallback')),
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    room_id TEXT NOT NULL,
    client_request_id TEXT NOT NULL CHECK (length(client_request_id) BETWEEN 8 AND 160 AND client_request_id NOT GLOB '*[^A-Za-z0-9._:-]*'),
    payload TEXT CHECK (payload IS NULL OR (json_valid(payload) AND json_type(payload) = 'object')),
    payload_hash TEXT NOT NULL CHECK (length(payload_hash) = 64 AND payload_hash NOT GLOB '*[^0-9a-f]*'),
    payload_divergence_seen INTEGER NOT NULL DEFAULT 0 CHECK (payload_divergence_seen IN (0, 1)),
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'submitting', 'accepted', 'retryable_pre_dispatch', 'outcome_unknown', 'dead', 'permanent_conflict', 'manual_review')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    available_at INTEGER NOT NULL,
    first_attempt_at INTEGER,
    iris_request_id TEXT,
    claim_token TEXT,
    lease_until INTEGER,
    terminal_reason TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    UNIQUE (scope, message_id, phase, ordinal),
    CONSTRAINT outbox_replayable CHECK (status IN ('accepted', 'dead', 'permanent_conflict') OR
        (payload IS NOT NULL AND length(trim(room_id)) > 0)),
    CONSTRAINT outbox_review CHECK (
        (status = 'manual_review' AND terminal_reason IS NOT NULL AND length(trim(terminal_reason)) > 0) OR
        (status <> 'manual_review' AND terminal_reason IS NULL)
    )
) STRICT;

CREATE INDEX outbox_due ON iris_reply_outbox(available_at, created_at, id)
    WHERE status IN ('pending', 'submitting', 'retryable_pre_dispatch', 'outcome_unknown');
CREATE INDEX outbox_expiration ON iris_reply_outbox(expires_at, id) WHERE status <> 'manual_review';

CREATE TABLE game_reply_chunk_cursor (
    reply_id INTEGER PRIMARY KEY REFERENCES iris_reply_outbox(id) ON DELETE CASCADE,
    chunks_sent INTEGER NOT NULL DEFAULT 0 CHECK (chunks_sent >= 0),
    updated_at INTEGER NOT NULL
) STRICT;
