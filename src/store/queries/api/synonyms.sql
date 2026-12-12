SELECT alias, canonical, updated_at FROM game_synonyms
WHERE game = 'twentyq' AND (?1 = '' OR instr(lower(alias),lower(?1)) > 0 OR instr(lower(canonical),lower(?1)) > 0)
ORDER BY canonical, alias LIMIT 100
