SELECT name FROM pragma_table_info(?1)
WHERE name <> 'model_started' OR ?1 NOT IN ('iris_webhook_inbox', 'game_pending_messages')
ORDER BY name
