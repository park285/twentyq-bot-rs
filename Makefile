SHELL := /bin/bash
.SHELLFLAGS := -euo pipefail -c
.DEFAULT_GOAL := verify

.PHONY: verify lint formal rust migration release audit test build

verify: lint formal rust migration release audit

lint:
	git ls-files --cached --others --exclude-standard -z -- '*.sh' | xargs -0 -r -n 1 bash -n
	git ls-files --cached --others --exclude-standard -z -- '*.sh' | xargs -0 -r env -u SHELLCHECK_OPTS shellcheck --norc -x --severity=warning --format=gcc
	bash scripts/ci/actionlint.sh
	bash scripts/ci/verify-tools.sh scan

formal:
	bash scripts/ci/verify-tools.sh formal --require tla/PendingAdmission --require tla/PendingHead --require tla/DecisionRecovery --require tla/ReplyDelivery

rust:
	bash scripts/ci/rust-gate.sh

migration:
	bash scripts/sqlite/rehearse.sh

release:
	cargo build --workspace --release --locked --all-features --bins
	STACK_WORKER_PROFILE_FILE="$(CURDIR)/tests/fixtures/worker-profile.json" cargo run --release --locked --quiet --bin twentyq -- --check-worker-profile

audit:
	bash scripts/ci/rust-gate.sh --audit

test:
	cargo test --workspace --all-features --all-targets --locked
	cargo test --workspace --all-features --doc --locked

build:
	cargo build --workspace --all-features --bins --locked
