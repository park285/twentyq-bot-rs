UPDATE scope_leases SET expires_at = ?4
WHERE ordering_key = ?1 AND token = ?2 AND expires_at > ?3
