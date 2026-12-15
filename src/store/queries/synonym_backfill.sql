UPDATE twentyq_synonym_keys
SET alias_key = ?2, canonical_key = ?3
WHERE alias = ?1 AND canonical_key IS NULL AND EXISTS (
    SELECT 1 FROM game_synonyms WHERE game = 'twentyq' AND alias = ?1 AND canonical = ?4
)
