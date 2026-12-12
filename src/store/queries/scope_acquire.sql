INSERT INTO scope_leases(ordering_key, token, expires_at) VALUES (?1, ?2, ?3)
ON CONFLICT (ordering_key) DO UPDATE SET token = excluded.token, expires_at = excluded.expires_at
WHERE scope_leases.expires_at <= ?4
