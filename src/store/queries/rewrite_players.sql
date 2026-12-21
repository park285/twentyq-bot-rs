UPDATE user_stats SET id = char(0) || rowid;
UPDATE user_stats SET id = 'player:v3:' || octet_length(chat_id) || ':' || chat_id || ':' || user_id;
