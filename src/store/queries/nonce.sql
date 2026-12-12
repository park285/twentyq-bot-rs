INSERT INTO iris_nonce(scope, nonce_key, expires_at, created_at)
VALUES ('twentyq', ?1, ?2, ?3)
ON CONFLICT (scope, nonce_key) DO UPDATE SET
    expires_at = excluded.expires_at, created_at = excluded.created_at
WHERE iris_nonce.expires_at <= ?3
