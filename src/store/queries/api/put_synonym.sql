INSERT INTO game_synonyms(game, alias, canonical, updated_at)
VALUES ('twentyq', ?1, ?2, ?3)
ON CONFLICT(game, alias) DO UPDATE SET canonical = excluded.canonical, updated_at = excluded.updated_at
