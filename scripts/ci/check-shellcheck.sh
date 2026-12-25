#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
unset SHELLCHECK_OPTS

version="$(shellcheck --version | awk '$1 == "version:" { print $2 }')"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || [[ "$(printf '%s\n' 0.11.0 "$version" | sort -V | head -n 1)" != 0.11.0 ]]; then
  echo "ShellCheck 0.11.0 or newer is required, got ${version:-unknown}" >&2
  exit 1
fi
git ls-files --cached --others --exclude-standard -z -- '*.sh' .githooks/{pre-commit,pre-push,commit-msg,pre-rebase,reference-transaction} |
  while IFS= read -r -d '' path; do
    if [[ -f "$path" ]]; then printf '%s\0' "$path"; fi
  done |
  xargs -0 -r shellcheck --norc -x --severity=warning --format=gcc --
