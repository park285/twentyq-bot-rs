SELECT EXISTS (
    SELECT 1 FROM twentyq_synonym_keys AS k
    JOIN game_synonyms AS s ON s.game = 'twentyq' AND s.alias = k.alias
    WHERE k.alias = ?1 AND k.canonical_key IS NULL AND s.canonical = ?2
)
