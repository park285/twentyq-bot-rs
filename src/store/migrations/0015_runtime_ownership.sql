CREATE TABLE game_runtime_scope_owners (
    stored_id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL CHECK (length(room_id) > 0),
    thread_id TEXT CHECK (thread_id IS NULL OR length(thread_id) > 0)
) STRICT, WITHOUT ROWID;

UPDATE twentyq_state_origin SET scope_keys_checked = 0;
