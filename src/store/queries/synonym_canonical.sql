SELECT s.canonical FROM twentyq_synonym_keys AS k
JOIN game_synonyms AS s ON s.game = 'twentyq' AND s.alias = k.alias
WHERE k.canonical_key = ?1 ORDER BY k.alias LIMIT 1
