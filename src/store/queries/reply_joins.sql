LEFT JOIN game_reply_media AS media ON media.reply_id = o.id
LEFT JOIN game_reply_chunk_cursor AS cursor ON cursor.reply_id = o.id
