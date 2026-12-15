SELECT s.alias, s.canonical, k.alias, k.alias_key, k.canonical_key
FROM (SELECT alias, canonical FROM game_synonyms WHERE game = 'twentyq') AS s
FULL JOIN twentyq_synonym_keys AS k ON k.alias = s.alias
