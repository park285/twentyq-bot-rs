SELECT CAST(ordering_key AS BLOB) FROM scope_leases WHERE expires_at > ?1
