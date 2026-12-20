#!/usr/bin/env bash
set -euo pipefail
unset CDPATH

cd "$(dirname "$0")/../.."

run_tests() {
    (
        if [[ $1 == full ]]; then
            umask 0002
        fi
        cargo test --workspace --all-features --all-targets --locked
    )
    cargo test --workspace --all-features --doc --locked
}

build_binaries() {
    cargo build --workspace --all-features --bins --locked
}

if (( $# == 0 )); then
    cargo fmt --all -- --check
    bash scripts/ci/python-runner.sh -- -I scripts/ci/cargo-clippy-gate.py .
    run_tests full
    build_binaries
elif (( $# == 1 )) && [[ "$1" == --test ]]; then
    run_tests standalone
elif (( $# == 1 )) && [[ "$1" == --build ]]; then
    build_binaries
elif (( $# == 1 )) && [[ "$1" == --audit ]]; then
    cargo deny --locked check -D warnings
    cargo audit -D warnings
else
    echo "usage: $0 [--test|--build|--audit]" >&2
    exit 2
fi
