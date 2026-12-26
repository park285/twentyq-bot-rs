SELECT s.alias, s.canonical, s.updated_at, COALESCE(k.alias_key, ''), COALESCE(k.canonical_key, '')
FROM game_synonyms AS s
LEFT JOIN twentyq_synonym_keys AS k ON k.alias = s.alias
WHERE s.game = 'twentyq'
ORDER BY s.canonical, s.alias
