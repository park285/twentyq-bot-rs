#!/usr/bin/env bash
set -euo pipefail
unset CDPATH

cd "$(dirname "$0")/../.."

if (( $# )); then
    if [[ $# != 1 || "$1" != --audit ]]; then
        echo "usage: $0 [--audit]" >&2
        exit 2
    fi
    cargo deny --locked check -D warnings
    cargo audit -D warnings
    exit 0
fi

cargo fmt --all -- --check
bash scripts/ci/python-runner.sh -- -I scripts/ci/cargo-clippy-gate.py .
(umask 0002 && cargo test --workspace --all-features --all-targets --locked)
cargo test --workspace --all-features --doc --locked
cargo build --workspace --all-features --bins --locked
