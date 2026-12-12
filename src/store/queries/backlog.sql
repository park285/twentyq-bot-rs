SELECT worker, status, total, ?1 FROM queue_counts
UNION ALL
SELECT 'pending_queue', CASE WHEN continuation_token = claim_token THEN 'queued' ELSE claim_status END AS state, count(*), ?1
FROM game_pending_messages
WHERE claim_status IN ('queued', 'claimed')
  AND (expires_at > ?1 OR (claim_status = 'claimed' AND continuation_token IS DISTINCT FROM claim_token))
GROUP BY state
UNION ALL
SELECT 'pending_queue', 'dead', count(*), ?1
FROM game_pending_messages WHERE claim_status = 'dead' AND expires_at > ?1
UNION ALL
SELECT 'webhook_inbox', 'ready', count(*), coalesce(min(candidate.created_at),?1)
FROM iris_webhook_inbox AS candidate
WHERE candidate.status IN ('pending', 'processing') AND candidate.available_at <= ?1
    AND (candidate.status = 'pending' OR candidate.lease_until <= ?1)
    AND NOT EXISTS (SELECT 1 FROM scope_leases WHERE ordering_key=candidate.ordering_key AND expires_at > ?1)
    AND NOT EXISTS (SELECT 1 FROM iris_webhook_inbox AS prior
        WHERE prior.ordering_key=candidate.ordering_key AND prior.status IN ('pending','processing') AND prior.id<candidate.id)
UNION ALL
SELECT 'pending_queue', 'ready', count(*), coalesce(min(p.enqueued_at),?1)
FROM game_pending_messages AS p
WHERE p.claim_status IN ('queued','claimed')
    AND (p.expires_at > ?1 OR (p.claim_status='claimed' AND p.continuation_token IS DISTINCT FROM p.claim_token))
    AND (p.claim_status='queued' OR p.lease_until<=?1)
    AND NOT EXISTS (SELECT 1 FROM game_pending_messages AS prior
        WHERE prior.chat_id=p.chat_id AND prior.claim_status IN ('queued','claimed')
          AND (prior.enqueued_at,prior.id)<(p.enqueued_at,p.id)
          AND (prior.expires_at>?1 OR (prior.claim_status='claimed' AND prior.continuation_token IS DISTINCT FROM prior.claim_token)))
UNION ALL
SELECT 'reply_outbox', 'ready', count(*), coalesce(min(o.created_at),?1)
FROM iris_reply_outbox AS o
WHERE o.status IN ('pending','submitting','retryable_pre_dispatch','outcome_unknown')
    AND o.available_at<=?1 AND (o.lease_until IS NULL OR o.lease_until<=?1)
    AND NOT EXISTS (SELECT 1 FROM iris_reply_outbox AS prior
        WHERE prior.scope=o.scope AND prior.message_id=o.message_id AND prior.phase=o.phase AND prior.ordinal<o.ordinal
          AND prior.status IN ('pending','submitting','retryable_pre_dispatch','outcome_unknown'))
