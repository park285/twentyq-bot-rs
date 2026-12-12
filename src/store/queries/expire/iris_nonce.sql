DELETE FROM iris_nonce
WHERE (scope, nonce_key) IN (
    SELECT scope, nonce_key FROM iris_nonce
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
