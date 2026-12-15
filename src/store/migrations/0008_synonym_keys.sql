CREATE TABLE twentyq_synonym_keys (
    alias TEXT PRIMARY KEY,
    alias_key TEXT,
    canonical_key TEXT,
    CHECK ((alias_key IS NULL) = (canonical_key IS NULL))
) STRICT, WITHOUT ROWID;

CREATE INDEX synonym_alias_keys ON twentyq_synonym_keys(alias_key);
CREATE INDEX synonym_canonical_keys ON twentyq_synonym_keys(canonical_key);

INSERT INTO twentyq_synonym_keys(alias)
SELECT alias FROM game_synonyms WHERE game = 'twentyq';

CREATE TRIGGER synonym_insert AFTER INSERT ON game_synonyms
WHEN NEW.game = 'twentyq'
BEGIN
    INSERT INTO twentyq_synonym_keys(alias) VALUES (NEW.alias)
    ON CONFLICT(alias) DO UPDATE SET alias_key = NULL, canonical_key = NULL;
END;

CREATE TRIGGER synonym_update AFTER UPDATE OF game, alias, canonical ON game_synonyms
WHEN OLD.game = 'twentyq' OR NEW.game = 'twentyq'
BEGIN
    DELETE FROM twentyq_synonym_keys WHERE OLD.game = 'twentyq' AND alias = OLD.alias;
    INSERT INTO twentyq_synonym_keys(alias) SELECT NEW.alias WHERE NEW.game = 'twentyq'
    ON CONFLICT(alias) DO UPDATE SET alias_key = NULL, canonical_key = NULL;
END;

CREATE TRIGGER synonym_delete AFTER DELETE ON game_synonyms
WHEN OLD.game = 'twentyq'
BEGIN
    DELETE FROM twentyq_synonym_keys WHERE alias = OLD.alias;
END;
