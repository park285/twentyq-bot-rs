SELECT alias, canonical, updated_at FROM game_synonyms
WHERE game = 'twentyq'
ORDER BY canonical, alias
LIMIT ?1 OFFSET ?2
