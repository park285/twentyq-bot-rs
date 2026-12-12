CREATE INDEX category_expiration ON game_runtime_categories(expires_at);
CREATE INDEX hint_expiration ON game_runtime_hint_counts(expires_at);
CREATE INDEX vote_expiration ON game_runtime_surrender_votes(expires_at);
