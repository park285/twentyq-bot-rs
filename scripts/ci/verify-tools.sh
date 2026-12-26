#!/usr/bin/env bash
set -euo pipefail

readonly AST_GREP_VERSION=0.51.4
readonly TLA2TOOLS_VERSION=1.8.0
readonly TLA2TOOLS_SHA256=146093074e502bcb04763af8c32bb70d29f7ce7bc1a0f1107b139725385dcf89
readonly TLA2TOOLS_URL="https://github.com/park285/shared-rs/releases/download/tools-tla2tools-${TLA2TOOLS_VERSION}-${TLA2TOOLS_SHA256:0:12}/tla2tools.jar"
readonly ELAN_VERSION=4.5.0
readonly TLC_TIMEOUT_SECONDS="${TLC_TIMEOUT_SECONDS:-600}"

CACHE_ROOT="${IRIS_STACK_TOOL_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/iris-stack-tools}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"

usage() {
  cat >&2 <<'EOF'
Usage: verify-tools.sh <command> [args...]
  ast-grep [args...]        pinned ast-grep CLI
  scan                      stack ast-grep rules, Rust file lengths and lexical comment checks
  tla2tools-path            print the pinned tla2tools.jar path
  tlc SPEC.tla [CONFIG.cfg] run TLC on one model (default config: SPEC with .cfg)
  lake [args...]            run Lake under the pinned elan
  formal [--update-seal] [--require AREA/NAME]...
                            verify all TLA+ and Lean projects and seals, requiring the named tla/Model or lean/Project
EOF
  exit 2
}

fail() {
  printf 'verify-tools: %s\n' "$*" >&2
  exit 1
}

machine() {
  case "$(uname -m)" in
    x86_64 | amd64) printf 'x86_64\n' ;;
    aarch64 | arm64) printf 'aarch64\n' ;;
    *) fail "unsupported architecture: $(uname -m)" ;;
  esac
}

ast_grep_sha256() {
  case "$1" in
    x86_64) printf '%s\n' d45e3e09868fe7feda84a8d3ea507529c651b5a251e4a39b628a4030180b02e1 ;;
    aarch64) printf '%s\n' f69f77886e2facaf1ef953566f2dc50cbdc8a6ee0f491d77bbb213443fc7113b ;;
    *) return 1 ;;
  esac
}

elan_sha256() {
  case "$1" in
    x86_64) printf '%s\n' 797beeb1244d07a6887942f85b32b5c03339c5a69adbb24ffa6ca747eb6bd5e4 ;;
    aarch64) printf '%s\n' bcbd317af7c5b6a14c55cbaa601045f4bd2513ec36ae38cc0764bd894e270695 ;;
    *) return 1 ;;
  esac
}

fetch_verified() {
  local url="$1" dest="$2" sha="$3"
  curl -fsSL -o "$dest" "$url" || { printf 'verify-tools: download failed: %s\n' "$url" >&2; return 1; }
  printf '%s  %s\n' "$sha" "$dest" | sha256sum --check --status ||
    { printf 'verify-tools: sha256 mismatch: %s\n' "$url" >&2; return 1; }
}

new_stage() {
  (umask 077 && mkdir -p -- "$1") && mktemp -d -- "$1/.stage.XXXXXX"
}

ast_grep_bin() {
  local arch sha dir stage
  arch="$(machine)"
  dir="$CACHE_ROOT/ast-grep/$AST_GREP_VERSION-$arch"
  if [[ ! -x "$dir/ast-grep" ]]; then
    sha="$(ast_grep_sha256 "$arch")" || return 1
    stage="$(new_stage "$CACHE_ROOT/ast-grep")" || return 1
    if ! fetch_verified "https://github.com/ast-grep/ast-grep/releases/download/$AST_GREP_VERSION/app-$arch-unknown-linux-gnu.zip" "$stage/app.zip" "$sha" ||
      ! unzip -q "$stage/app.zip" ast-grep -d "$stage" ||
      ! chmod 0755 "$stage/ast-grep" ||
      ! mkdir -p -- "$dir" ||
      ! mv -f -- "$stage/ast-grep" "$dir/ast-grep"; then
      rm -r -f -- "$stage"
      return 1
    fi
    rm -r -f -- "$stage"
  fi
  printf '%s\n' "$dir/ast-grep"
}

tla2tools_jar() {
  local dir="$CACHE_ROOT/tla2tools/$TLA2TOOLS_VERSION/$TLA2TOOLS_SHA256" stage
  if [[ -f "$dir/tla2tools.jar" ]]; then
    printf '%s  %s\n' "$TLA2TOOLS_SHA256" "$dir/tla2tools.jar" | sha256sum --check --status ||
      { printf 'verify-tools: cached tla2tools.jar sha256 mismatch: %s\n' "$dir" >&2; return 1; }
  else
    stage="$(new_stage "$CACHE_ROOT/tla2tools")" || return 1
    if ! fetch_verified "$TLA2TOOLS_URL" "$stage/tla2tools.jar" "$TLA2TOOLS_SHA256" ||
      ! mkdir -p -- "$dir" ||
      ! mv -f -- "$stage/tla2tools.jar" "$dir/tla2tools.jar"; then
      rm -r -f -- "$stage"
      return 1
    fi
    rm -r -f -- "$stage"
  fi
  printf '%s\n' "$dir/tla2tools.jar"
}

elan_home() {
  local arch sha home stage
  arch="$(machine)"
  home="$CACHE_ROOT/elan/$ELAN_VERSION"
  if [[ ! -x "$home/bin/lake" ]]; then
    sha="$(elan_sha256 "$arch")" || return 1
    stage="$(new_stage "$CACHE_ROOT/elan")" || return 1
    if ! fetch_verified "https://github.com/leanprover/elan/releases/download/v$ELAN_VERSION/elan-$arch-unknown-linux-gnu.tar.gz" "$stage/elan.tar.gz" "$sha" ||
      ! tar -xzf "$stage/elan.tar.gz" -C "$stage" elan-init ||
      ! ELAN_HOME="$stage/home" "$stage/elan-init" -y --no-modify-path --default-toolchain none >/dev/null ||
      [[ ! -x "$stage/home/bin/lake" ]] ||
      ! { mv -T -- "$stage/home" "$home" 2>/dev/null || [[ -x "$home/bin/lake" ]]; }; then
      rm -r -f -- "$stage"
      return 1
    fi
    rm -r -f -- "$stage"
  fi
  printf '%s\n' "$home"
}

tlc_abort() {
  local pid
  for pid in $(jobs -p); do
    kill -TERM "$pid" 2>/dev/null || true
  done
  wait || true
  [[ -z "${tlc_meta:-}" ]] || rm -r -f -- "$tlc_meta"
  exit "$1"
}

run_tlc() {
  local spec config jar status=0
  spec="$(realpath -e -- "$1")" || fail "missing spec: $1"
  if [[ $# -ge 2 ]]; then
    config="$(realpath -e -- "$2")" || fail "missing config: $2"
  else
    config="$(realpath -e -- "${spec%.tla}.cfg")" || fail "missing config: ${spec%.tla}.cfg"
  fi
  jar="$(tla2tools_jar)" || return 1
  tlc_meta=""
  trap 'tlc_abort 130' INT
  trap 'tlc_abort 143' TERM
  tlc_meta="$(mktemp -d)" || return 1
  (cd "$(dirname -- "$spec")" && exec timeout --foreground "$TLC_TIMEOUT_SECONDS" java -XX:+UseParallelGC -Djava.io.tmpdir="$tlc_meta" -cp "$jar" tlc2.TLC \
    -workers "${TLC_WORKERS:-auto}" -metadir "$tlc_meta" -noGenerateSpecTE -config "$config" "$(basename -- "$spec")") &
  wait "$!" || status=$?
  rm -r -f -- "$tlc_meta"
  tlc_meta=""
  trap - INT TERM
  return "$status"
}

run_lake() {
  local home
  home="$(elan_home)" || return 1
  ELAN_HOME="$home" PATH="$home/bin:$PATH" "$home/bin/lake" "$@"
}

python_bin() {
  if [[ -n "${CI_PYTHON_BIN:-}" ]]; then
    printf '%s\n' "$CI_PYTHON_BIN"
  elif [[ -f "$REPO_ROOT/scripts/ci/python-runtime.sh" ]]; then
    (
      # shellcheck source=/dev/null
      source "$REPO_ROOT/scripts/ci/python-runtime.sh" && repo_python_init >&2 && printf '%s\n' "$CI_PYTHON_BIN"
    )
  elif [[ -f "$REPO_ROOT/tools/ci/python-runtime.sh" ]]; then
    (
      # shellcheck source=/dev/null
      source "$REPO_ROOT/tools/ci/python-runtime.sh" && stack_python_init >&2 && printf '%s\n' "$CI_PYTHON_BIN"
    )
  elif [[ -f "$REPO_ROOT/.python-version" ]]; then
    printf 'verify-tools: %s pins Python in .python-version but has no python-runtime.sh helper\n' "$REPO_ROOT" >&2
    return 1
  else
    command -v python3 || { printf 'verify-tools: python3 not found\n' >&2; return 1; }
  fi
}

source_files() {
  git ls-files -z --stage |
    awk -v RS='\0' -v ORS='\0' '$1 ~ /^100/ { sub(/^[^\t]*\t/, ""); print }' || return
  if [[ "$1" == all ]]; then
    git ls-files -z --others --exclude-standard
  fi
}

regular_source_files() {
  local path parent
  while IFS= read -r -d '' path; do
    [[ -f "$path" && ! -L "$path" ]] || continue
    parent=$path
    while [[ "$parent" == */* ]]; do
      parent=${parent%/*}
      [[ ! -L "$parent" ]] || continue 2
    done
    printf '%s\0' "$path"
  done
}

run_scan() {
  local bin config mode list python status=0
  bin="$(ast_grep_bin)" || return 1
  python="$(python_bin)" || return 1
  if [[ -f "$REPO_ROOT/sgconfig.yml" ]]; then
    config="$REPO_ROOT/sgconfig.yml"
    mode=all
  else
    config="$SCRIPT_DIR/ast-grep/sgconfig.yml"
    mode=tracked
  fi
  list="$(mktemp)"
  (cd "$REPO_ROOT" && source_files "$mode" | sort -zu | regular_source_files) > "$list" || { rm -f -- "$list"; return 1; }
  (cd "$REPO_ROOT" && xargs -0 -r "$bin" scan --config "$config" --report-style short -- < "$list") || status=1
  "$python" "$SCRIPT_DIR/lexical-no-comments.py" --root "$REPO_ROOT" --files-from "$list" --ast-grep "$bin" --config "$config" || status=1
  rm -f -- "$list"
  return "$status"
}

lean_modules() (
  local project="${1%/}" source module root roots=() declared
  shopt -s globstar nullglob
  declared="$(grep -c -E '(^|[^[:alnum:]_])srcDir([^[:alnum:]_]|$)' "$project/lakefile.toml" || true)"
  mapfile -t roots < <(sed -n -E "s/^[[:space:]]*srcDir[[:space:]]*=[[:space:]]*([\"'])([^\"']*)\\1[[:space:]]*\$/\\2/p" "$project/lakefile.toml")
  if ((declared != ${#roots[@]})); then
    printf 'verify-tools: %s/lakefile.toml declares srcDir in a form other than srcDir = "dir"\n' "${project#"$REPO_ROOT"/}" >&2
    return 1
  fi
  ((${#roots[@]})) || roots=(.)
  for root in "${roots[@]}"; do
    for source in "$project/$root"/**/*.lean; do
      module="${source#"$project/$root/"}"
      module="${module%.lean}"
      printf '%s\n' "${module//\//.}"
    done
  done
)

seal_entry_hash() {
  local entry="$1" spec lock_rel pkg pkg_list repo_real target_real
  if [[ "$entry" == cargo-lock:* ]]; then
    spec="${entry#cargo-lock:}"
    if [[ "$spec" == *:* ]]; then
      lock_rel="${spec%%:*}"
      pkg="${spec#*:}"
      [[ -n "$lock_rel" && -n "$pkg" && "$pkg" != *:* && "$lock_rel" != /* && "/$lock_rel/" != */../* ]] || {
        printf 'verify-tools: malformed cargo-lock entry %s\n' "$entry" >&2
        return 1
      }
    else
      lock_rel="Cargo.lock"
      pkg="$spec"
    fi
    [[ ! -L "$REPO_ROOT/$lock_rel" && -f "$REPO_ROOT/$lock_rel" ]] || {
      printf 'verify-tools: missing %s for %s\n' "$lock_rel" "$entry" >&2
      return 1
    }
    repo_real="$(realpath -e -- "$REPO_ROOT")" || return 1
    target_real="$(realpath -e -- "$REPO_ROOT/$lock_rel")" || return 1
    [[ "$target_real" == "$repo_real"/* ]] || {
      printf 'verify-tools: lockfile escapes repository %s\n' "$entry" >&2
      return 1
    }
    pkg_list="$(awk -v target="$pkg" '
      function flush_pkg() {
        if (in_pkg && name == target) {
          if (ver == "") exit 2
          printf "%s\t%s\t%s\t%s\n", name, ver, src, cksum
          found = 1
        }
      }
      $0 == "[[package]]" { flush_pkg(); in_pkg = 1; name = ""; ver = ""; src = ""; cksum = ""; next }
      /^\[/ { flush_pkg(); in_pkg = 0; next }
      in_pkg && /^name = "/ { name = substr($0, 9, length($0) - 9) }
      in_pkg && /^version = "/ { ver = substr($0, 12, length($0) - 12) }
      in_pkg && /^source = "/ { src = substr($0, 11, length($0) - 11) }
      in_pkg && /^checksum = "/ { cksum = substr($0, 13, length($0) - 13) }
      END { flush_pkg(); if (!found) exit 1 }
    ' "$REPO_ROOT/$lock_rel")" || {
      printf 'verify-tools: missing cargo-lock entry %s\n' "$entry" >&2
      return 1
    }
    printf '%s\n' "$pkg_list" | sort -u | sha256sum | awk '{print $1}'
  else
    [[ ! -L "$REPO_ROOT/$entry" && -f "$REPO_ROOT/$entry" ]] || { printf 'verify-tools: missing sealed target %s\n' "$entry" >&2; return 1; }
    repo_real="$(realpath -e -- "$REPO_ROOT")" || return 1
    target_real="$(realpath -e -- "$REPO_ROOT/$entry")" || return 1
    [[ "$target_real" == "$repo_real"/* ]] || { printf 'verify-tools: sealed target escapes repository %s\n' "$entry" >&2; return 1; }
    sha256sum < "$REPO_ROOT/$entry" | awk '{print $1}'
  fi
}

check_seal_file() {
  local seal="$1" update="$2" line expected entry actual tmp="" status=0 count=0
  if ((update == 1)); then
    tmp="$(mktemp "$(dirname -- "$seal")/.seal.XXXXXX")"
  fi
  while IFS= read -r line || [[ -n "$line" ]]; do
    [[ -n "$line" ]] || continue
    expected="${line%%  *}"
    entry="${line#*  }"
    if [[ ! "$expected" =~ ^[0-9a-f]{64}$ || "$expected" == "$line" || -z "$entry" || "$entry" == /* || "/$entry/" == */../* ]]; then
      printf 'verify-tools: malformed seal line in %s: %s\n' "${seal#"$REPO_ROOT"/}" "$line" >&2
      [[ -n "$tmp" ]] && rm -f -- "$tmp"
      return 1
    fi
    count=$((count + 1))
    actual="$(seal_entry_hash "$entry")" || { [[ -n "$tmp" ]] && rm -f -- "$tmp"; return 1; }
    if ((update == 1)); then
      printf '%s  %s\n' "$actual" "$entry" >> "$tmp"
    elif [[ "$actual" != "$expected" ]]; then
      printf 'verify-tools: seal mismatch for %s in %s\n' "$entry" "${seal#"$REPO_ROOT"/}" >&2
      status=1
    fi
  done < "$seal"
  if ((count == 0)); then
    printf 'verify-tools: empty seal file %s\n' "${seal#"$REPO_ROOT"/}" >&2
    [[ -n "$tmp" ]] && rm -f -- "$tmp"
    return 1
  fi
  if ((update == 1)); then
    chmod 0644 -- "$tmp"
    mv -f -- "$tmp" "$seal"
  fi
  return "$status"
}

collect_tlc_configs() {
  local model="$1" name="${1%/}" config entry line
  local -n plan="$2"
  local -A unsealed=()
  name="${name##*/}"
  [[ -f "$model$name.tla" && -f "$model$name.cfg" ]] ||
    fail "${model#"$REPO_ROOT"/} needs $name.tla and $name.cfg"
  [[ -f "${model}seal.sha256" && ! -L "${model}seal.sha256" ]] ||
    fail "missing TLC seal: ${model#"$REPO_ROOT"/}seal.sha256"
  shopt -s nullglob dotglob
  local normal=("$model"*.cfg) mutations=("${model}mutations/"*.cfg)
  shopt -u nullglob dotglob
  for config in "${normal[@]}" "${mutations[@]}"; do
    entry="${config#"$REPO_ROOT"/}"
    [[ "${config##*/}" != .* ]] || fail "hidden TLC configuration: $entry"
    [[ -f "$config" && ! -L "$config" ]] || fail "invalid TLC configuration: $entry"
    unsealed["$entry"]=1
  done
  ((${#mutations[@]})) || fail "missing TLC mutations: ${model#"$REPO_ROOT"/}mutations/"
  while IFS= read -r line || [[ -n "$line" ]]; do
    [[ "$line" == *.cfg ]] || continue
    entry="${line#*  }"
    [[ "${line%%  *}" =~ ^[0-9a-f]{64}$ && -n "${unsealed[$entry]:-}" ]] ||
      fail "missing, misplaced or duplicate TLC configuration in ${model#"$REPO_ROOT"/}seal.sha256: $entry"
    unset 'unsealed[$entry]'
  done < "${model}seal.sha256"
  for entry in "${!unsealed[@]}"; do
    fail "unsealed TLC configuration: $entry"
  done
  plan+=("${normal[@]}" "${mutations[@]}")
}

run_formal() {
  local update_seal=0 model name config spec configs=() project module_names modules=() ran=0 status=0 mut_status seal
  while (($# > 0)); do
    case "$1" in
      --update-seal) update_seal=1 ;;
      --require)
        [[ ${2:-} =~ ^(tla|lean)/[A-Za-z][A-Za-z0-9_]*$ ]] || usage
        [[ -f "$REPO_ROOT/verification/$2/seal.sha256" ]] || fail "required verification target or seal missing: $2"
        shift
        ;;
      *) usage ;;
    esac
    shift
  done
  for model in "$REPO_ROOT"/verification/tla/*/; do
    [[ -d "$model" ]] || continue
    collect_tlc_configs "$model" configs
  done
  for config in "${configs[@]}"; do
    ran=1
    name="${config#"$REPO_ROOT"/verification/tla/}"
    name="${name%%/*}"
    spec="verification/tla/$name/$name.tla"
    if [[ "$config" == "$REPO_ROOT/verification/tla/$name/mutations/"* ]]; then
      printf 'verify-tools: TLC mutation %s mutations/%s (expect exit 12)\n' "$spec" "${config##*/}"
      mut_status=0
      run_tlc "$REPO_ROOT/$spec" "$config" || mut_status=$?
      if ((mut_status != 12)); then
        printf 'verify-tools: mutation %s exited %d, want 12\n' "${config#"$REPO_ROOT"/}" "$mut_status" >&2
        status=1
      fi
    else
      printf 'verify-tools: TLC %s %s\n' "$spec" "${config##*/}"
      run_tlc "$REPO_ROOT/$spec" "$config" || status=1
    fi
  done
  for project in "$REPO_ROOT"/verification/lean/*/; do
    [[ -d "$project" ]] || continue
    if [[ ! -f "$project/lakefile.toml" ]]; then
      printf 'verify-tools: %s has no lakefile.toml\n' "${project#"$REPO_ROOT"/}" >&2
      status=1
      continue
    fi
    ran=1
    printf 'verify-tools: lake build --wfail %s\n' "${project#"$REPO_ROOT"/}"
    if (cd "$project" && run_lake build --wfail); then
      if ! module_names="$(lean_modules "$project")" || [[ -z "$module_names" ]]; then
        printf 'verify-tools: %s has no project modules to audit\n' "${project#"$REPO_ROOT"/}" >&2
        status=1
      else
        mapfile -t modules <<< "$module_names"
        (cd "$project" && run_lake build --wfail "${modules[@]/#/+}" &&
          run_lake env lean --run "$SCRIPT_DIR/lean-axiom-audit.lean" "${modules[@]}") || status=1
      fi
    else
      status=1
    fi
  done
  for seal in "$REPO_ROOT"/verification/tla/*/seal.sha256 "$REPO_ROOT"/verification/lean/*/seal.sha256; do
    [[ -f "$seal" ]] || continue
    if ((update_seal == 1 && status != 0)); then
      printf 'verify-tools: skipping --update-seal due to prior failure\n' >&2
      break
    fi
    check_seal_file "$seal" "$update_seal" || status=1
  done
  if ((ran == 0 && status == 0)); then
    [[ "$SCRIPT_DIR" == "$REPO_ROOT/tools/lint" ]] || fail "no formal verification under $REPO_ROOT/verification"
    printf 'verify-tools: no formal verification under %s/verification\n' "$REPO_ROOT"
  fi
  return "$status"
}

[[ $# -ge 1 ]] || usage
command="$1"
shift
case "$command" in
  ast-grep) bin="$(ast_grep_bin)" || exit 1; exec "$bin" "$@" ;;
  scan) [[ $# -eq 0 ]] || usage; run_scan ;;
  tla2tools-path) [[ $# -eq 0 ]] || usage; tla2tools_jar ;;
  tlc) [[ $# -ge 1 && $# -le 2 ]] || usage; run_tlc "$@" ;;
  lake) run_lake "$@" ;;
  formal) run_formal "$@" ;;
  *) usage ;;
esac
