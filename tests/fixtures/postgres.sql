INSERT INTO schema_migrations(filename, applied_at) VALUES ('0036_twentyq_baseline.sql','2026-11-01 00:00:00.123456+00');
INSERT INTO audit_logs(session_id,question_index,verdict,reason,admin_user_id,created_at)
VALUES ('game-100',1,'APPROVED','synthetic','admin','2026-11-11 12:00:00+00');
INSERT INTO refund_logs(session_id,user_id,admin_user_id,reason,created_at)
VALUES ('game-100','u1','admin','synthetic','2026-11-11 12:00:00+00');
INSERT INTO game_sessions(session_id,chat_id,category,target,result,participant_count,question_count,completed_at,created_at)
VALUES ('game-100','room','food','사과','CORRECT',1,17,'2026-11-11 11:12:13.012345+00','2026-11-11 11:12:13+00');
INSERT INTO game_logs(session_id,chat_id,user_id,sender,category,question_count,hint_count,wrong_guess_count,result,target,completed_at,created_at)
VALUES ('game-100','room','u1','사용자','food',17,1,0,'CORRECT','사과','2026-11-11 11:12:13+00','2026-11-11 11:12:13+00');
INSERT INTO game_completion_stats_events(session_id,user_id,payload_hash,recorded_at)
VALUES ('game-100','u1',repeat('b',64),'2026-11-11 11:12:13+00');
INSERT INTO game_completion_analytics_events(session_id,session_payload_hash,logs_payload_hash,recorded_at)
VALUES ('game-100',repeat('c',64),repeat('d',64),'2026-11-11 11:12:13+00');
INSERT INTO user_stats(id,chat_id,user_id,total_games_started,total_games_completed,category_stats_json,created_at,updated_at)
VALUES ('room:u1','room','u1',2,1,'{"FOOD":{"gamesCompleted":1,"surrenders":0,"questionsAsked":17,"hintsUsed":1,"bestTarget":"사과"}}','2026-11-11 11:00:00+00','2026-11-11 11:12:13+00');
INSERT INTO user_nickname_map(chat_id,user_id,last_sender,last_seen_at,created_at)
VALUES ('room','u1','사용자','2026-11-11 11:12:13+00','2026-11-11 11:12:13+00');
INSERT INTO game_synonyms(game,alias,canonical,updated_at) VALUES ('twentyq','냥이','고양이','2026-11-11 11:12:13+00');
INSERT INTO game_runtime_sessions(game,chat_id,secret,expires_at,created_at,updated_at)
VALUES ('twentyq','room','{"target":"고양이","category":"organism","intro":"스무고개","description":"{}"}','2099-06-01 00:00:00+00','2026-11-11 11:12:13+00','2026-11-11 11:12:13+00');
INSERT INTO game_runtime_categories(game,chat_id,category,expires_at,updated_at)
VALUES ('twentyq','room','organism','2099-06-01 00:00:00+00','2026-11-11 11:12:13+00');
INSERT INTO game_runtime_hint_counts(game,chat_id,count,expires_at,updated_at)
VALUES ('twentyq','room',1,'2099-06-01 00:00:00+00','2026-11-11 11:12:13+00');
INSERT INTO game_runtime_history(game,chat_id,item,expires_at,created_at)
VALUES ('twentyq','room','{"questionNumber":-1,"question":"힌트 #1","answer":"야행성입니다","isChain":false}','2099-06-01 00:00:00+00','2026-11-11 11:12:13+00');
INSERT INTO game_runtime_players(game,chat_id,user_id,sender,expires_at,created_at,updated_at)
VALUES ('twentyq','room','u1','사용자','2099-06-01 00:00:00+00','2026-11-11 11:12:13+00','2026-11-11 11:12:13+00');
INSERT INTO game_runtime_judge_consensus(game,chat_id,user_id,target,guess,result,consensus,votes,expires_at,created_at)
VALUES ('twentyq','room','u1','고양이','개','REJECT','{"result":"REJECT"}','[]','2099-06-01 00:00:00+00','2026-11-11 11:12:13+00');
INSERT INTO game_runtime_wrong_guesses(game,chat_id,user_id,guess,expires_at,created_at)
VALUES ('twentyq','room','u1','개','2099-06-01 00:00:00+00','2026-11-11 11:12:13+00');
INSERT INTO game_runtime_topic_history(game,chat_id,scope,category,topic,expires_at,created_at)
VALUES ('twentyq','room','global','','사과','2099-06-01 00:00:00+00','2026-11-11 11:12:13+00');
INSERT INTO game_runtime_surrender_votes(game,chat_id,vote,expires_at,updated_at)
VALUES ('twentyq','room','{"initiator":"u1","eligiblePlayers":["u1","u2"],"approvals":["u1"],"createdAt":5000}','2099-06-01 00:00:00+00','2026-11-11 11:12:13+00');
INSERT INTO game_rate_limits(game,chat_id,user_id,bucket,expires_at)
VALUES ('twentyq','room','u1','twentyq:guess','2026-11-11 11:12:43+00');
INSERT INTO game_pending_messages(game,chat_id,user_id,payload,enqueued_at,expires_at)
VALUES ('twentyq','room','a','{"messageId":"first","roomId":"room","content":"/스자 현황","isChainBatch":false}','2026-11-11 11:12:13+00','2099-06-01 00:00:00+00');
INSERT INTO iris_nonce(scope,nonce_key,expires_at,created_at)
VALUES ('twentyq','unit-test-only','2099-06-01 00:00:00.000001+00','2026-11-11 11:12:13+00');
INSERT INTO iris_webhook_inbox(scope,message_id,ordering_key,payload,status,terminal_reason,terminal_at,created_at,updated_at,available_at)
VALUES ('twentyq','sha256:'||repeat('1',64),'sha256:'||repeat('2',64),'{"fixture":true,"ratio":0.0123456789012345678901234567}','manual_review','callback_timeout_uncertain','2026-11-11 11:12:13+00','2026-11-11 11:12:13+00','2026-11-11 11:12:13+00','2026-11-11 11:12:13+00');
WITH original AS (
    SELECT '{"chatId":"room","type":"final","text":"' || repeat('가',500) || '남은 답변"}' AS body
)
INSERT INTO iris_reply_outbox(scope,message_id,phase,ordinal,room_id,client_request_id,payload,payload_hash,status,expires_at,created_at,updated_at,available_at,attempts,first_attempt_at)
SELECT 'twentyq','legacy','reply',0,'room','twentyq:v1:legacy:reply:0:c1',body::jsonb,encode(sha256(convert_to(body,'UTF8')),'hex'),'outcome_unknown','2099-06-01 00:00:00+00','2026-11-11 11:12:13+00','2026-11-11 11:12:13+00','2026-11-11 11:12:13+00',1,'2026-11-11 11:12:13+00' FROM original;
INSERT INTO game_reply_chunk_cursor(reply_id,chunks_sent,updated_at) VALUES (1,1,'2026-11-11 11:12:13+00');
ALTER SEQUENCE game_logs_id_seq RESTART WITH 912;
ALTER SEQUENCE game_sessions_id_seq RESTART WITH 131;
DO $$ BEGIN PERFORM nextval('game_sessions_id_seq'); END $$;
