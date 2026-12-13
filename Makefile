SHELL := /bin/bash
.SHELLFLAGS := -euo pipefail -c
.DEFAULT_GOAL := verify

.PHONY: verify lint formal rust migration release audit test build replay

verify: lint formal rust migration release audit

lint:
	git ls-files --cached --others --exclude-standard -z -- '*.sh' | xargs -0 -r -n 1 bash -n
	git ls-files --cached --others --exclude-standard -z -- '*.sh' | xargs -0 -r env -u SHELLCHECK_OPTS shellcheck --norc -x --severity=warning --format=gcc
	bash scripts/ci/actionlint.sh
	bash scripts/ci/verify-tools.sh scan

formal:
	bash scripts/ci/python-runner.sh -- -I scripts/ci/formal.py

rust:
	bash scripts/ci/rust-gate.sh

migration:
	bash scripts/sqlite/rehearse.sh

release:
	cargo build --workspace --release --locked --all-features --bins
	STACK_WORKER_PROFILE_FILE="$(CURDIR)/tests/fixtures/worker-profile.json" cargo run --release --locked --quiet --bin twentyq -- --check-worker-profile

audit:
	bash scripts/ci/rust-gate.sh --audit

replay:
	test -s private/game-replay.jsonl
	test -s private/topic-checks.jsonl
	TWENTYQ_REPLAY_FILE="$(CURDIR)/private/game-replay.jsonl" \
	TWENTYQ_REPLAY_CHECKS="$(CURDIR)/private/topic-checks.jsonl" \
	cargo test --offline --locked --lib runtime::tests::replay::archived_games -- --exact --nocapture \
	  | awk '/^games=[1-9][0-9]* / { games=1 } /^topic_checks=[1-9][0-9]* / { checks=1 } { print } END { exit !(games && checks) }'

test:
	cargo test --workspace --all-features --all-targets --locked
	cargo test --workspace --all-features --doc --locked

build:
	cargo build --workspace --all-features --bins --locked
