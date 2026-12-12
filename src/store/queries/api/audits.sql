SELECT id, session_id, question_index, verdict, reason, admin_user_id, created_at FROM audit_logs
ORDER BY created_at DESC, id DESC LIMIT ?1 OFFSET ?2
