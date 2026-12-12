\set ON_ERROR_STOP on
\set QUIET on
\pset format unaligned
\pset tuples_only on
\pset pager off
BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL search_path = pg_catalog, public;
SET LOCAL TIME ZONE 'UTC';
SET LOCAL DateStyle = 'ISO, YMD';
SET LOCAL lock_timeout = '10s';

DO $check$
DECLARE expected text[] := ARRAY[
    'audit_logs', 'game_completion_analytics_events', 'game_completion_stats_events',
    'game_logs', 'game_pending_messages', 'game_pending_queue_guards',
    'game_processing_locks', 'game_rate_limits', 'game_reply_chunk_cursor',
    'game_runtime_categories', 'game_runtime_hint_counts', 'game_runtime_history',
    'game_runtime_judge_consensus', 'game_runtime_locks', 'game_runtime_players',
    'game_runtime_sessions', 'game_runtime_surrender_votes', 'game_runtime_topic_history',
    'game_runtime_wrong_guesses', 'game_sessions', 'game_synonyms', 'iris_nonce',
    'iris_reply_outbox', 'iris_webhook_inbox', 'refund_logs', 'schema_migrations',
    'user_nickname_map', 'user_stats'
];
BEGIN
    IF expected IS DISTINCT FROM (
        SELECT array_agg(tablename::text ORDER BY tablename::text COLLATE "C")
        FROM pg_tables WHERE schemaname = 'public'
    ) THEN
        RAISE EXCEPTION 'Unexpected TwentyQ table inventory';
    END IF;
    IF EXISTS (SELECT FROM pg_sequences WHERE schemaname = 'public'
        AND (increment_by <> 1 OR cycle OR min_value < 1)) THEN
        RAISE EXCEPTION 'Unsupported TwentyQ sequence settings';
    END IF;
    IF EXISTS (SELECT FROM public.game_runtime_locks WHERE expires_at > now())
        OR EXISTS (SELECT FROM public.game_processing_locks WHERE expires_at > now())
        OR EXISTS (SELECT FROM public.game_pending_messages WHERE claim_status = 'claimed' AND (continuation_token IS DISTINCT FROM claim_token OR lease_until > now()))
        OR EXISTS (SELECT FROM public.iris_webhook_inbox WHERE status = 'processing')
        OR EXISTS (SELECT FROM public.iris_reply_outbox WHERE lease_until > now()) THEN
        RAISE EXCEPTION 'Active work must settle before exporting TwentyQ';
    END IF;
    IF EXISTS (
        SELECT FROM (
            SELECT id, lag(id) OVER (
                PARTITION BY game, chat_id, date_trunc('milliseconds', enqueued_at)
                ORDER BY enqueued_at, id
            ) AS previous_id
            FROM public.game_pending_messages
            WHERE claim_status IN ('queued','claimed')
        ) AS positions WHERE previous_id > id
    ) THEN
        RAISE EXCEPTION 'Millisecond conversion would reorder pending messages';
    END IF;
END
$check$;

SELECT json_build_object('kind','header','version',1,'database',current_database());

WITH sources AS (
    SELECT t.oid, t.relname,
        CASE WHEN EXISTS (SELECT FROM pg_attribute WHERE attrelid=t.oid AND attname='id' AND NOT attisdropped)
            THEN pg_get_serial_sequence(format('public.%I', t.relname), 'id') END AS sequence_name
    FROM pg_class AS t
    WHERE t.relnamespace = 'public'::regnamespace AND t.relkind = 'r'
      AND t.relname NOT IN ('game_pending_queue_guards','game_processing_locks','game_runtime_locks')
)
SELECT format(
    $export$
    SELECT json_build_object('kind','table','name',%1$L,'columns',%2$L::json,
        'rows',count(*),'sequence',%3$s) FROM public.%1$I;
    SELECT json_build_object('kind','row','data',body,'sha256',encode(sha256(convert_to(body,'UTF8')),'hex'))
    FROM (SELECT to_jsonb(t)::text AS body FROM public.%1$I AS t) AS encoded;
    $export$,
    s.relname,
    (SELECT json_agg(attname ORDER BY attname::text COLLATE "C") FROM pg_attribute
        WHERE attrelid=s.oid AND attnum>0 AND NOT attisdropped),
    CASE WHEN sequence_name IS NULL THEN 'NULL' ELSE
        format('(SELECT CASE WHEN is_called THEN last_value ELSE last_value - 1 END FROM %s)', sequence_name::regclass)
    END
)
FROM sources AS s
ORDER BY (s.relname = 'game_reply_chunk_cursor'), s.relname::text COLLATE "C"
\gexec
COMMIT;
\echo {"kind":"end"}
