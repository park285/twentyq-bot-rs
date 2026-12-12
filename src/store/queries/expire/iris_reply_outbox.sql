DELETE FROM iris_reply_outbox
WHERE (id) IN (
    SELECT id FROM iris_reply_outbox
    WHERE status <> 'manual_review' AND status IN ('accepted', 'dead', 'permanent_conflict') AND expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
