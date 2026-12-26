#!/usr/bin/env bash
set -euo pipefail
ROOT="$(git rev-parse --show-toplevel)"
cd "$ROOT"

BASE="${1:-origin/main}"

command -v cargo-nextest >/dev/null 2>&1 || {
  echo "check-fast: cargo-nextest is required: cargo install --locked cargo-nextest" >&2
  exit 1
}

. scripts/sccache-env.sh
RUSTC_WORKSPACE_WRAPPER="${RUSTC_WORKSPACE_WRAPPER:-$(rustup which clippy-driver 2>/dev/null || command -v clippy-driver)}"
export RUSTC_WORKSPACE_WRAPPER

changed_files=$(
  git diff --name-only "$BASE"...HEAD -- '*.rs' Cargo.toml '**/Cargo.toml' 2>/dev/null || true
)

if [ -z "$changed_files" ]; then
  echo "==> no rust changes since $BASE — nothing to do"
  exit 0
fi

direct_crates=$(
  echo "$changed_files" | while read -r f; do
    [ -z "$f" ] && continue
    d="$(dirname "$f")"
    while [ "$d" != "." ] && [ ! -f "$d/Cargo.toml" ]; do
      d="$(dirname "$d")"
    done
    if [ -f "$d/Cargo.toml" ] && grep -q '^name' "$d/Cargo.toml"; then
      grep -m1 '^name' "$d/Cargo.toml" | sed 's/name = "\(.*\)"/\1/'
    fi
  done | sort -u
)

if [ -z "$direct_crates" ]; then
  echo "==> no workspace crates touched — nothing to do"
  exit 0
fi

expanded=$(
  for c in $direct_crates; do
    echo "$c"
    cargo tree --invert -p "$c" --depth 1 --prefix none --workspace 2>/dev/null \
      | awk '{print $1}' \
      | grep -v '^$' || true
  done | sort -u
)

echo "==> changed crates: $(echo "$direct_crates" | tr '\n' ' ')"
echo "==> testing (with direct rdeps): $(echo "$expanded" | tr '\n' ' ')"

p_args=()
for c in $expanded; do
  p_args+=(-p "$c")
done

echo "==> rustfmt (changed files only)"
echo "$changed_files" | grep '\.rs$' | xargs -I{} -n1 rustfmt --check {} || {
  echo "rustfmt would change files — run 'cargo fmt --all'"
  exit 1
}

r_args=()
for c in $expanded; do
  r_args+=(--crate "$c")
done
echo "==> lint ratchet"
clippy_json="$(mktemp)"
trap 'rm -f "$clippy_json"' EXIT
./scripts/clippy-replay.sh "$clippy_json" "${p_args[@]}"
cargo run --locked -q -p orca-lint-ratchet -- check --root . --from-json "$clippy_json" \
  --baseline .config/lint-baseline.json "${r_args[@]}"

echo "==> tests (nextest, reusing the clippy-replay build)"
cargo nextest run --locked --all-features "${p_args[@]}" --no-fail-fast

echo "==> fast check passed"
