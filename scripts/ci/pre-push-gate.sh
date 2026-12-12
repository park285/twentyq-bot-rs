#!/usr/bin/env bash
set -euo pipefail
unset CDPATH
cd "$(dirname "$0")/../.."
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX

if (( $# )); then
    echo "usage: $0" >&2
    exit 2
fi
if [[ -n "${BASE_SHA:-}" || -n "${HEAD_SHA:-}" ]]; then
    head="$(git rev-parse --verify --end-of-options "${HEAD_SHA:?HEAD_SHA is required}^{commit}")"
    if [[ "$(git rev-parse --verify HEAD)" != "$head" ]]; then
        echo "HEAD_SHA does not match checkout" >&2
        exit 1
    fi
    if [[ -n "${BASE_SHA:-}" && ! "$BASE_SHA" =~ ^0{40}$ ]]; then
        base="$(git rev-parse --verify --end-of-options "$BASE_SHA^{commit}")"
        git diff --no-ext-diff --no-renames --name-status "$base" "$head" --
    fi
fi

exec make verify
