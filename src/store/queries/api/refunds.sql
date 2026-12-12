SELECT id, session_id, user_id, admin_user_id, reason, created_at FROM refund_logs
ORDER BY created_at DESC, id DESC LIMIT ?1 OFFSET ?2
