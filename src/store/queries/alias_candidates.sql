SELECT alias_key, canonical_key FROM twentyq_synonym_keys
WHERE alias_key >= ?1 ORDER BY alias_key
