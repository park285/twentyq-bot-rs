#!/usr/bin/env bash
set -euo pipefail
case "${RUNNER_OS:?}/${RUNNER_ARCH:?}" in
  Linux/ARM64) archive_url="https://releases.astral.sh/github/uv/releases/download/0.13.14/uv-aarch64-unknown-linux-gnu.tar.gz"; expected_sha="491d65a789c851fd4c05d7bcd053086bcfd0c949f4bacf80dff267da2d2b16bc" ;;
  Linux/X64) archive_url="https://releases.astral.sh/github/uv/releases/download/0.13.14/uv-x86_64-unknown-linux-gnu.tar.gz"; expected_sha="7102a7a85acbd33cd847451ead0b1e955ce28029e17ddb6bcc2bbc35f8fa2595" ;;
  *) echo 'unsupported uv bootstrap platform' >&2; exit 1 ;;
esac
work_dir="$(mktemp -d "${RUNNER_TEMP:?}/uv-bootstrap.XXXXXX")"
trap 'rm -rf -- "$work_dir"' EXIT
curl --fail --silent --show-error --location --proto "=https" --tlsv1.2 --max-time 120 "$archive_url" -o "$work_dir/uv.tar.gz"
printf '%s  %s\n' "$expected_sha" "$work_dir/uv.tar.gz" | sha256sum --check --status
tar -xzf "$work_dir/uv.tar.gz" -C "$work_dir" --strip-components=1
install_dir="$(mktemp -d "${RUNNER_TEMP}/iris-uv-0.13.14.XXXXXX")"
install -m 0755 "$work_dir/uv" "$install_dir/uv"
[[ "$("$install_dir/uv" --version)" == "uv 0.13.14"* ]]
printf '%s\n' "$install_dir" >>"${GITHUB_PATH:?}"
