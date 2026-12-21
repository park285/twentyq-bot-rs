SELECT payload ->> 'chatId', payload ->> 'threadId', message_id FROM iris_reply_outbox
WHERE payload IS NOT NULL AND (json_type(payload, '$.threadId') = 'text' OR room_id GLOB 'roomthread:*')
