SELECT payload ->> 'chatId', payload ->> 'threadId' FROM iris_reply_outbox
WHERE payload IS NOT NULL AND json_type(payload, '$.threadId') = 'text'
