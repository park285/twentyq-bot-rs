SELECT EXISTS (SELECT 1 FROM twentyq_synonym_keys WHERE canonical_key = ?1)
    OR EXISTS (SELECT 1 FROM twentyq_synonym_keys WHERE alias_key = ?1 AND alias <> ?2)
