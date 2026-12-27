SELECT o.available_at, o.created_at, o.id
FROM iris_reply_outbox AS done
CROSS JOIN iris_reply_outbox AS sibling
  ON sibling.scope = done.scope AND sibling.message_id = done.message_id
 AND (sibling.phase = done.phase OR (done.phase IN ('reply', 'queued_reply') AND sibling.phase = 'chain_reply'))
CROSS JOIN iris_reply_outbox AS o NOT INDEXED ON o.id = sibling.id AND done.id = ?5
