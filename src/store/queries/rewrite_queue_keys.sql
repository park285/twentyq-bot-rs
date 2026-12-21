CREATE TEMP TABLE lease_upgrade (
    old_key TEXT PRIMARY KEY,
    new_key TEXT NOT NULL UNIQUE
) STRICT, WITHOUT ROWID;
INSERT INTO lease_upgrade
SELECT l.ordering_key,
       CASE WHEN min(e.new_key) FILTER (WHERE e.claim_token = l.token) = max(e.new_key) FILTER (WHERE e.claim_token = l.token)
            THEN min(e.new_key) FILTER (WHERE e.claim_token = l.token)
            WHEN min(e.new_key) = max(e.new_key) THEN min(e.new_key) END
FROM scope_leases AS l JOIN scope_evidence AS e ON e.old_key = l.ordering_key
GROUP BY l.ordering_key;
UPDATE scope_leases SET ordering_key = char(0) || old_key
FROM lease_upgrade WHERE ordering_key = old_key AND old_key <> new_key;
UPDATE scope_leases SET ordering_key = new_key
FROM lease_upgrade WHERE ordering_key = char(0) || old_key AND old_key <> new_key;
DROP TABLE lease_upgrade;

CREATE TEMP TABLE inbox_upgrade (
    id INTEGER PRIMARY KEY,
    new_key TEXT NOT NULL
) STRICT;
INSERT INTO inbox_upgrade
SELECT i.id, CASE WHEN min(e.new_key) = max(e.new_key) THEN min(e.new_key) END
FROM scope_evidence AS e CROSS JOIN iris_webhook_inbox AS i
  ON i.scope = 'twentyq' AND i.message_id = e.message_id AND i.ordering_key = e.old_key
WHERE i.status <> 'manual_review'
GROUP BY i.id;
INSERT INTO inbox_upgrade
SELECT i.id, e.new_key FROM iris_webhook_inbox AS i
JOIN (SELECT old_key, min(new_key) AS new_key FROM scope_evidence
      GROUP BY old_key HAVING min(new_key) = max(new_key)) AS e ON i.ordering_key = e.old_key
WHERE i.status = 'completed' AND i.payload = '{}'
  AND NOT EXISTS (SELECT 1 FROM inbox_upgrade WHERE id = i.id);
UPDATE iris_webhook_inbox AS i SET ordering_key = u.new_key
FROM inbox_upgrade AS u WHERE i.id = u.id AND i.ordering_key <> u.new_key;
DROP TABLE inbox_upgrade;

UPDATE game_pending_messages AS p SET chat_id = ':' || char(0) || p.id
FROM scope_evidence AS e WHERE p.id = e.pending_id AND p.chat_id <> e.new_id;
UPDATE game_pending_messages AS p SET chat_id = e.new_id
FROM scope_evidence AS e WHERE p.id = e.pending_id AND p.chat_id <> e.new_id;
DROP TABLE scope_evidence;
DROP TABLE scope_upgrade;
