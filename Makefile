SHELL := /bin/bash
.SHELLFLAGS := -euo pipefail -c
.DEFAULT_GOAL := verify
RUST_TEST := cargo test --workspace --all-features --all-targets --locked

.PHONY: verify lint formal rust release audit test build replay

verify: lint audit formal rust release

lint:
	bash scripts/ci/check-shellcheck.sh
	bash scripts/ci/actionlint.sh
	bash scripts/ci/verify-tools.sh scan

formal:
	bash scripts/ci/python-runner.sh -- -I scripts/ci/formal.py

rust:
	cargo fmt --all -- --check
	cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
	umask 0002; $(RUST_TEST)

release:
	cargo build --workspace --release --locked --all-features --bins
	STACK_WORKER_PROFILE_FILE="$(CURDIR)/tests/fixtures/worker-profile.json" cargo run --release --locked --quiet --bin twentyq -- --check-worker-profile

audit:
	cargo deny --locked check -D warnings
	cargo audit -D warnings

replay:
	test -s private/game-replay.jsonl
	test -s private/topic-checks.jsonl
	TWENTYQ_REPLAY_FILE="$(CURDIR)/private/game-replay.jsonl" \
	TWENTYQ_REPLAY_CHECKS="$(CURDIR)/private/topic-checks.jsonl" \
	cargo test --offline --locked --lib runtime::tests::replay::archived_games -- --exact --nocapture \
	  | awk '/^games=[1-9][0-9]* / { games=1 } /^topic_checks=[1-9][0-9]* / { checks=1 } { print } END { exit !(games && checks) }'

test:
	$(RUST_TEST)

build:
	cargo build --workspace --all-features --bins --locked
