DELETE FROM iris_webhook_inbox
WHERE (id) IN (
    SELECT id FROM iris_webhook_inbox
    WHERE status = 'manual_review' AND terminal_at <= ?1 - 2592000000
    ORDER BY terminal_at, id LIMIT ?2
)
