#!/usr/bin/env bash
set -uo pipefail

ORCA_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$(dirname "${BASH_SOURCE[0]}")/orca-lint-lib.sh"
REPO_ROOT="$(git rev-parse --show-toplevel)"
cd "$REPO_ROOT" || exit 1

node_ts() {
  node --experimental-strip-types --no-warnings "$@"
}

failed=()
check() {
  local name=$1
  shift
  echo "==> $name"
  "$@" || failed+=("$name")
}

rust_checks() {
  local output flag flags=()
  if ! output="$(node_ts "$ORCA_ROOT/lint/clippy-flags.ts" "$ORCA_ROOT/Cargo.toml" "$REPO_ROOT/Cargo.toml")" || [ -z "$output" ]; then
    echo "orca-lint: could not derive clippy flags from orca's [workspace.lints]" >&2
    failed+=(clippy-flags)
    return
  fi
  while IFS= read -r flag; do flags+=("$flag"); done <<<"$output"
  check rustfmt env -u RUSTFMT cargo fmt --all -- --check --config-path "$ORCA_ROOT/rustfmt.toml"
  check rustfmt-attributes rustfmt_attributes
  check doc-descriptions doc_descriptions
  check data-derives data_derives
  check clippy env CLIPPY_CONF_DIR="$ORCA_ROOT" cargo clippy --workspace --all-targets --locked -- -D warnings "${flags[@]}" -A clippy::multiple_crate_versions
  check dup-crates plugin_dup_crates
  local deny_config
  deny_config="$(mktemp)"
  if node_ts "$ORCA_ROOT/lint/deny-config.ts" "$ORCA_ROOT/lint/rules/deny.toml" "$REPO_ROOT/.config/lint/deny.toml" "$deny_config" "$ORCA_ROOT/.config/lint/deny.toml"; then
    check cargo-deny cargo deny --manifest-path "$REPO_ROOT/Cargo.toml" --config "$deny_config" check
  else
    failed+=(deny-config)
  fi
  rm -f "$deny_config"
  check architecture node_ts "$ORCA_ROOT/lint/architecture.ts"
  check shared-types node_ts "$ORCA_ROOT/lint/shared-types.ts"
}

plugin_dup_crates() {
  local current added
  current="$(cargo tree -d --workspace --locked -e normal,build --depth 0 --target all \
    | grep '^[a-z]' | sed 's/ (proc-macro)$//' | sort -u \
    | awk '{n[$1]++; l[NR]=$0; k[NR]=$1} END {for (i = 1; i <= NR; i++) if (n[k[i]] > 1) print l[i]}' || true)"
  added="$(comm -13 <(grep . "$ORCA_ROOT/docs/dup-baseline.txt" | sort -u) <(printf '%s\n' "$current") | grep . || true)"
  if [ -n "$added" ]; then
    echo "dup-crates: duplicate crate versions orca's own graph does not have; unify them:" >&2
    echo "$added" >&2
    return 1
  fi
  echo "dup-crates: every duplicate is one orca already tracks in docs/dup-baseline.txt"
}

rustfmt_attributes() {
  tracked_files '*.rs' | xargs -0 node --experimental-strip-types --no-warnings "$ORCA_ROOT/lint/rustfmt-attributes.ts"
}

data_derives() {
  tracked_files '*.rs' | xargs -0 node --experimental-strip-types --no-warnings "$ORCA_ROOT/lint/data-derives.ts"
}

doc_descriptions() {
  tracked_files '*.rs' | xargs -0 node --experimental-strip-types --no-warnings "$ORCA_ROOT/lint/doc-descriptions.ts"
}

shellcheck_flags() {
  local key value
  while IFS='=' read -r key value || [ -n "$key" ]; do
    case "$key" in
      external-sources) [ "$value" = true ] && echo "--external-sources" ;;
      source-path) echo "--source-path=$value" ;;
      enable) echo "--enable=$value" ;;
      disable) echo "--exclude=$value" ;;
      shell) echo "--shell=$value" ;;
      severity) echo "--severity=$value" ;;
      '') ;;
      *)
        echo "orca-lint: unsupported .shellcheckrc key: $key" >&2
        return 1
        ;;
    esac
  done <"$ORCA_ROOT/.shellcheckrc"
}

shell_checks() {
  local output line scripts=() rc_flags=()
  while IFS= read -r -d '' line; do scripts+=("$line"); done < <(shell_scripts)
  [ "${#scripts[@]}" -gt 0 ] || return 0
  if ! output="$(shellcheck_flags)"; then
    failed+=(shellcheck-flags)
    return
  fi
  while IFS= read -r line; do [ -n "$line" ] && rc_flags+=("$line"); done <<<"$output"
  check shellcheck-directives no_directives "${scripts[@]}"
  check shellcheck env -u SHELLCHECK_OPTS shellcheck --norc ${rc_flags[@]+"${rc_flags[@]}"} "${scripts[@]}"
}

tree_state() {
  git status --porcelain -- "$1"
  git diff HEAD -- "$1" | git hash-object --stdin
}

ui_checks() {
  local manifest dir before
  while read -r manifest; do
    dir="$(dirname "$manifest")"
    grep -q '"@argyle-labs/eslint-config"' "$manifest" || {
      echo "orca-lint: $manifest does not depend on @argyle-labs/eslint-config" >&2
      failed+=("eslint-config:$dir")
      continue
    }
    check "npm ci:$dir" npm ci --prefix "$dir"
    before="$(tree_state "$dir")"
    check "build:$dir" npm run --if-present --prefix "$dir" build:committed
    check "build drift:$dir" test "$before" = "$(tree_state "$dir")"
    check "eslint:$dir" npm exec --prefix "$dir" -- eslint --max-warnings 0 "$dir"
    if grep -q '"svelte-check"' "$manifest"; then
      check "svelte-check:$dir" npm exec --prefix "$dir" -- svelte-check --fail-on-warnings --workspace "$dir"
    else
      check "tsc:$dir" npm exec --prefix "$dir" -- tsc --noEmit -p "$dir"
    fi
  done < <(git ls-files 'package.json' '*/package.json')
}

typos_tracked() {
  tracked_files | xargs -0 typos --isolated --config "$ORCA_ROOT/_typos.toml" --force-exclude --
}

[ -f Cargo.toml ] && rust_checks
check typos typos_tracked
check taplo taplo fmt --check --config "$ORCA_ROOT/taplo.toml"
check yamllint yamllint --strict -c "$ORCA_ROOT/.yamllint.yaml" .
check comments node_ts "$ORCA_ROOT/lint/comments.ts"
check duplication node_ts "$ORCA_ROOT/lint/duplication.ts"
shell_checks
ui_checks

if [ "${#failed[@]}" -gt 0 ]; then
  printf 'orca-lint: failed: %s\n' "${failed[*]}" >&2
  exit 1
fi
echo "orca-lint: ok"
