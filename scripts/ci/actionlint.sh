#!/usr/bin/env bash
set -euo pipefail
readonly ACTIONLINT_VERSION=1.7.12

asset() {
    case "$(uname -m)" in
        x86_64 | amd64) printf '%s %s\n' amd64 8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8 ;;
        aarch64 | arm64) printf '%s %s\n' arm64 325e971b6ba9bfa504672e29be93c24981eeb1c07576d730e9f7c8805afff0c6 ;;
        *) exit 1 ;;
    esac
}

read -r arch digest < <(asset)
cache="${IRIS_STACK_TOOL_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/iris-stack-tools}"
dir="$cache/actionlint/$ACTIONLINT_VERSION-$arch"
if [[ ! -x "$dir/actionlint" ]]; then
    umask 077
    mkdir -p "$dir"
    work="$(mktemp -d "$dir/install.XXXXXXXX")"
    trap 'rm -r -- "$work"' EXIT
    archive="actionlint_${ACTIONLINT_VERSION}_linux_$arch.tar.gz"
    curl --fail --silent --show-error --location --proto '=https' --max-time 120 \
        "https://github.com/rhysd/actionlint/releases/download/v$ACTIONLINT_VERSION/$archive" -o "$work/package"
    printf '%s  %s\n' "$digest" "$work/package" | sha256sum --check --status
    tar -xzf "$work/package" -C "$work" actionlint
    chmod 0755 "$work/actionlint"
    mv "$work/actionlint" "$dir/"
fi
"$dir/actionlint" "$@"
