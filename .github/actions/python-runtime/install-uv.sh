#!/usr/bin/env bash
set -euo pipefail
case "${RUNNER_OS:?}/${RUNNER_ARCH:?}" in
  Linux/ARM64) archive_url="https://releases.astral.sh/github/uv/releases/download/0.13.15/uv-aarch64-unknown-linux-gnu.tar.gz"; expected_sha="9c7ffc5ef480251577f6388ef1c09b5d717a61df5b23bdbd03ebf63ee9102767" ;;
  Linux/X64) archive_url="https://releases.astral.sh/github/uv/releases/download/0.13.15/uv-x86_64-unknown-linux-gnu.tar.gz"; expected_sha="0bfe1e1319fcf977189b2cae1e39de6525f9412714a580b5c6d209d03e7dceab" ;;
  *) echo 'unsupported uv bootstrap platform' >&2; exit 1 ;;
esac
work_dir="$(mktemp -d "${RUNNER_TEMP:?}/uv-bootstrap.XXXXXX")"
trap 'rm -rf -- "$work_dir"' EXIT
curl --fail --silent --show-error --location --proto "=https" --tlsv1.2 --max-time 120 "$archive_url" -o "$work_dir/uv.tar.gz"
printf '%s  %s\n' "$expected_sha" "$work_dir/uv.tar.gz" | sha256sum --check --status
tar -xzf "$work_dir/uv.tar.gz" -C "$work_dir" --strip-components=1
install_dir="$(mktemp -d "${RUNNER_TEMP}/iris-uv-0.13.15.XXXXXX")"
install -m 0755 "$work_dir/uv" "$install_dir/uv"
[[ "$("$install_dir/uv" --version)" == "uv 0.13.15"* ]]
printf '%s\n' "$install_dir" >>"${GITHUB_PATH:?}"
