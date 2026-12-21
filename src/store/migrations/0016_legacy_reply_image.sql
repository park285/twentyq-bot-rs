CREATE INDEX reply_legacy_image ON iris_reply_outbox(id)
WHERE payload IS NOT NULL AND json_type(payload, '$.image') IS NOT NULL;
