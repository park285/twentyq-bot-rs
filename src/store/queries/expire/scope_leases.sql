DELETE FROM scope_leases
WHERE (ordering_key) IN (
    SELECT ordering_key FROM scope_leases
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
