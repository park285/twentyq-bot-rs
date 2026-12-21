CREATE TEMP TABLE scope_evidence (
    old_id TEXT NOT NULL,
    new_id TEXT NOT NULL,
    old_key TEXT NOT NULL,
    new_key TEXT NOT NULL,
    message_id TEXT,
    claim_token TEXT,
    pending_id INTEGER UNIQUE
) STRICT;
CREATE INDEX temp.scope_source ON scope_evidence(old_id, new_id);
CREATE INDEX temp.scope_owner ON scope_evidence(old_key, claim_token, new_key);
CREATE TEMP TABLE scope_upgrade (
    old_id TEXT PRIMARY KEY,
    new_id TEXT NOT NULL UNIQUE,
    final_id TEXT NOT NULL UNIQUE
) STRICT, WITHOUT ROWID;
