#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

baseline_file=docs/dup-baseline.txt
mode="${1:-check}"

if grep -q '^\[profile\.dev\.build-override\]' Cargo.toml; then
  echo "check-dup-crates: [profile.dev.build-override] splits host and target builds; remove it (see docs/build-profiles.md)" >&2
  exit 1
fi

shipped_targets=(
  x86_64-unknown-linux-gnu
  aarch64-unknown-linux-gnu
  x86_64-unknown-linux-musl
  aarch64-unknown-linux-musl
  x86_64-apple-darwin
  aarch64-apple-darwin
)
current="$(for target in "${shipped_targets[@]}"; do
  cargo tree -d --workspace --locked -e normal,build --depth 0 --target "$target"
done | grep '^[a-z]' | sed 's/ (proc-macro)$//' | sort -u \
  | awk '{ versions[$1]++; line[NR] = $0; name[NR] = $1 } END { for (i = 1; i <= NR; i++) if (versions[name[i]] > 1) print line[i] }' \
  | sort -u || true)"
baseline="$(grep . "$baseline_file" | sort -u || true)"
added="$(comm -13 <(printf '%s\n' "$baseline") <(printf '%s\n' "$current") | grep . || true)"
removed="$(comm -23 <(printf '%s\n' "$baseline") <(printf '%s\n' "$current") | grep . || true)"

case "$mode" in
  check)
    if [ -n "$added" ]; then
      echo "check-dup-crates: new duplicate crate versions; unify them:" >&2
      echo "$added" >&2
      exit 1
    fi
    if [ -n "$removed" ]; then
      echo "check-dup-crates: duplicates resolved; run scripts/check-dup-crates.sh update:" >&2
      echo "$removed" >&2
      exit 1
    fi
    echo "check-dup-crates: duplicate crate versions match $baseline_file ($(grep -c . <<<"$current" || true))"
    ;;
  update)
    if [ -n "$added" ]; then
      echo "check-dup-crates: refusing to add duplicates to the baseline:" >&2
      echo "$added" >&2
      exit 1
    fi
    printf '%s\n' "$current" | grep . >"$baseline_file" || : >"$baseline_file"
    echo "check-dup-crates: baseline set to $(grep -c . "$baseline_file" || true) entries"
    ;;
  *)
    echo "usage: scripts/check-dup-crates.sh [check|update]" >&2
    exit 2
    ;;
esac
