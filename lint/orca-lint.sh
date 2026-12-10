#!/usr/bin/env bash
set -uo pipefail

ORCA_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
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
  local flags
  mapfile -t flags < <(node_ts "$ORCA_ROOT/lint/clippy-flags.ts" "$ORCA_ROOT/Cargo.toml")
  check rustfmt cargo fmt --all -- --check
  check clippy env CLIPPY_CONF_DIR="$ORCA_ROOT" cargo clippy --workspace --all-targets --locked -- -D warnings "${flags[@]}"
  check cargo-deny cargo deny --manifest-path "$REPO_ROOT/Cargo.toml" check --config "$ORCA_ROOT/deny.toml"
  check architecture node_ts "$ORCA_ROOT/lint/architecture.ts"
  check shared-types node_ts "$ORCA_ROOT/lint/shared-types.ts"
}

shell_checks() {
  local scripts rc_flags
  mapfile -t scripts < <(git ls-files '*.sh')
  [ "${#scripts[@]}" -gt 0 ] || return 0
  mapfile -t rc_flags < <(sed -n 's/^\([a-z-]*\)=\(.*\)$/--\1=\2/p' "$ORCA_ROOT/.shellcheckrc")
  check shellcheck shellcheck "${rc_flags[@]}" "${scripts[@]}"
}

ui_checks() {
  local manifest dir
  while read -r manifest; do
    dir="$(dirname "$manifest")"
    grep -q '"@argyle-labs/eslint-config"' "$manifest" || {
      echo "orca-lint: $manifest does not depend on @argyle-labs/eslint-config" >&2
      failed+=("eslint-config:$dir")
      continue
    }
    check "npm ci:$dir" npm ci --prefix "$dir"
    check "eslint:$dir" npm exec --prefix "$dir" -- eslint --max-warnings 0 "$dir"
    if grep -q '"svelte-check"' "$manifest"; then
      check "svelte-check:$dir" npm exec --prefix "$dir" -- svelte-check --fail-on-warnings --workspace "$dir"
    else
      check "tsc:$dir" npm exec --prefix "$dir" -- tsc --noEmit -p "$dir"
    fi
  done < <(git ls-files 'package.json' '*/package.json' | grep -E '(^|/)package\.json$')
}

[ -f Cargo.toml ] && rust_checks
check typos typos --config "$ORCA_ROOT/_typos.toml"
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
