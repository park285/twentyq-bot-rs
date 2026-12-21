INSERT INTO scope_upgrade (old_id, new_id, old_key, new_key) VALUES (?1, ?2, ?3, ?4)
ON CONFLICT (old_id) DO NOTHING
