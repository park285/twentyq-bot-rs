INSERT INTO game_reply_chunk_cursor(reply_id, chunks_sent, updated_at)
VALUES (?1, ?2, ?3)
ON CONFLICT(reply_id) DO UPDATE SET chunks_sent = excluded.chunks_sent, updated_at = excluded.updated_at
WHERE game_reply_chunk_cursor.chunks_sent = excluded.chunks_sent - 1
