SELECT k.alias, s.canonical
FROM twentyq_synonym_keys AS k INDEXED BY synonym_canonical_keys
JOIN game_synonyms AS s ON s.game = 'twentyq' AND s.alias = k.alias
WHERE k.canonical_key IS NULL
ORDER BY k.alias LIMIT ?1
