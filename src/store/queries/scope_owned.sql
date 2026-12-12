SELECT EXISTS (SELECT 1 FROM scope_leases WHERE ordering_key = ?1 AND token = ?2 AND expires_at > ?3)
