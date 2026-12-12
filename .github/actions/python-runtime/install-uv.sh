#!/usr/bin/env bash
set -euo pipefail
case "${RUNNER_OS:?}/${RUNNER_ARCH:?}" in
  Linux/ARM64) archive_url="https://releases.astral.sh/github/uv/releases/download/0.13.13/uv-aarch64-unknown-linux-gnu.tar.gz"; expected_sha="0fde2c32458c8679c6abfd391a99a3c313527d777859ac2331aa9882bff0aa9e" ;;
  Linux/X64) archive_url="https://releases.astral.sh/github/uv/releases/download/0.13.13/uv-x86_64-unknown-linux-gnu.tar.gz"; expected_sha="f5721ccf97321af0b405ca7d615a830a332848e3dfb293bcd93e95c829ab37a9" ;;
  *) echo 'unsupported uv bootstrap platform' >&2; exit 1 ;;
esac
work_dir="$(mktemp -d "${RUNNER_TEMP:?}/uv-bootstrap.XXXXXX")"
trap 'rm -rf -- "$work_dir"' EXIT
curl --fail --silent --show-error --location --proto "=https" --tlsv1.2 --max-time 120 "$archive_url" -o "$work_dir/uv.tar.gz"
printf '%s  %s\n' "$expected_sha" "$work_dir/uv.tar.gz" | sha256sum --check --status
tar -xzf "$work_dir/uv.tar.gz" -C "$work_dir" --strip-components=1
install_dir="$(mktemp -d "${RUNNER_TEMP}/iris-uv-0.13.13.XXXXXX")"
install -m 0755 "$work_dir/uv" "$install_dir/uv"
[[ "$("$install_dir/uv" --version)" == "uv 0.13.13"* ]]
printf '%s\n' "$install_dir" >>"${GITHUB_PATH:?}"
