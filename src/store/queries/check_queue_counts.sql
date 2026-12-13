WITH actual(worker,status,total) AS (
    SELECT 'webhook_inbox', status, count(*) FROM iris_webhook_inbox GROUP BY status
    UNION ALL
    SELECT 'reply_outbox', status, count(*) FROM iris_reply_outbox GROUP BY status
)
SELECT NOT EXISTS (
    SELECT 1 FROM actual FULL JOIN queue_counts AS stored USING(worker,status)
    WHERE coalesce(actual.total,0) <> coalesce(stored.total,0)
)
