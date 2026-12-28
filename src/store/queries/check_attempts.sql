SELECT EXISTS (SELECT 1 FROM iris_webhook_inbox
               WHERE status IN ('pending','processing') AND attempts >= ?1)