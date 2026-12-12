DELETE FROM iris_webhook_inbox
WHERE (id) IN (
    SELECT id FROM iris_webhook_inbox
    WHERE status = 'completed' AND terminal_at <= ?1 - 691200000
    ORDER BY terminal_at, id LIMIT ?2
)
