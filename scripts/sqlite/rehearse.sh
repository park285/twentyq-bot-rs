#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
image="docker.io/library/postgres:19.0-alpine@sha256:8b0ff4cdf221f0c53d7fcda681d3b461be725c492cd881c5ec9c0ad25023f188"
[[ "$(podman info --format '{{.Host.Security.Rootless}}')" == true ]]
podman pull --policy=missing "$image" >/dev/null
umask 077
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT

run_fixture() {
    {
        printf '%s\n' '\o /dev/null'
        cat tests/fixtures/postgres_baseline.sql tests/fixtures/postgres.sql
        printf '%s\n' "$1"
        printf '%s\n' '\o'
        cat scripts/sqlite/export.sql
    } | podman run --pull=never --rm --network=none --read-only --image-volume=ignore \
        --user postgres --tmpfs /tmp:rw,mode=1777,size=256m -i --entrypoint sh "$image" -eu -c '
        initdb --auth-local=peer --auth-host=reject --locale-provider=builtin --builtin-locale=C.UTF-8 --encoding=UTF8 -D /tmp/fixture >/dev/null
        pg_ctl -D /tmp/fixture -l /tmp/fixture.log -o "-k /tmp -c listen_addresses=" -w start >/dev/null
        createdb -h /tmp twentyq_fixture
        psql -X -qAt -v ON_ERROR_STOP=1 -h /tmp -d twentyq_fixture
    '
}

run_invalid() {
    if run_fixture "$1" > "$tmp/failed" 2> "$tmp/log"; then
        printf 'expected export rejection\n' >&2
        exit 1
    fi
    grep -Fq -- "$2" "$tmp/log"
    [[ ! -s "$tmp/failed" ]]
}

run_fixture '' > "$tmp/export"
cmp tests/fixtures/postgres19.jsonl "$tmp/export"
cp tests/fixtures/postgres19_released.jsonl "$tmp/released"
for file in export released; do
    jq -c 'select(.name != "schema_migrations" and (.kind != "row" or (.data | fromjson | has("filename") | not)))' \
        "$tmp/$file" > "$tmp/$file.data"
done
cmp "$tmp/export.data" "$tmp/released.data"
cargo run --locked --quiet --bin twentyq-state -- import-postgres twentyq_fixture "$tmp/released" "$tmp/store/game.db" |
    jq -e '.tables.schema_migrations == 35 and (.tables | length == 25)' >/dev/null
[[ "$(cargo run --locked --quiet --bin twentyq-state -- check "$tmp/store/game.db")" == Imported ]]

run_invalid "INSERT INTO game_processing_locks(game,chat_id,token,expires_at) VALUES ('twentyq','room','busy',now()+interval '1 hour');" \
    'Active work must settle'
run_invalid "INSERT INTO game_pending_messages(game,chat_id,user_id,payload,enqueued_at,expires_at,id) VALUES
    ('twentyq','room','early','{}','2026-11-11 11:12:14.000001+00','2099-06-01+00',3),
    ('twentyq','room','late','{}','2026-11-11 11:12:14.000002+00','2099-06-01+00',2);" \
    'Millisecond conversion would reorder'
run_invalid "UPDATE game_pending_messages SET claim_status='claimed', claim_token='old', claim_attempts=1, lease_until=now()-interval '1 second';" 'Active work must settle'
run_invalid "UPDATE iris_webhook_inbox SET status='processing', claim_token='old', lease_until=now()-interval '1 second', terminal_at=NULL, terminal_reason=NULL;" 'Active work must settle'
run_invalid "ALTER SEQUENCE game_sessions_id_seq INCREMENT BY 2;" 'Unsupported TwentyQ sequence settings'
cargo run --locked --quiet --bin twentyq-state -- import-postgres twentyq_fixture "$tmp/export" "$tmp/fresh/game.db" |
    jq -e '.tables.schema_migrations == 1 and (.tables | length == 25)' >/dev/null
[[ "$(cargo run --locked --quiet --bin twentyq-state -- check "$tmp/fresh/game.db")" == Imported ]]
