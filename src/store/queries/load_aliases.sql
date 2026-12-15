SELECT alias, alias_key FROM twentyq_synonym_keys
WHERE canonical_key = ?1 ORDER BY alias
