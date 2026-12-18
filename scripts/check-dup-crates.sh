#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

baseline_file=docs/dup-baseline.txt
mode="${1:-check}"

if grep -q '^\[profile\.dev\.build-override\]' Cargo.toml; then
  echo "check-dup-crates: [profile.dev.build-override] splits host and target builds; remove it" >&2
  exit 1
fi

count="$(cargo tree -d --workspace --locked -e normal,build --depth 0 \
  --target x86_64-unknown-linux-gnu --target aarch64-apple-darwin | grep -c '^[a-z]')"
baseline="$(tr -d '[:space:]' <"$baseline_file")"

case "$mode" in
  check)
    if [ "$count" -gt "$baseline" ]; then
      echo "check-dup-crates: $count duplicate crate entries, baseline $baseline; unify the new duplicate" >&2
      cargo tree -d --workspace --locked -e normal,build --depth 0 \
        --target x86_64-unknown-linux-gnu --target aarch64-apple-darwin | grep '^[a-z]' | sort -u >&2
      exit 1
    fi
    if [ "$count" -lt "$baseline" ]; then
      echo "check-dup-crates: $count duplicate crate entries, below baseline $baseline; run scripts/check-dup-crates.sh update" >&2
      exit 1
    fi
    echo "check-dup-crates: $count duplicate crate entries (baseline $baseline)"
    ;;
  update)
    if [ "$count" -gt "$baseline" ]; then
      echo "check-dup-crates: refusing to raise the baseline from $baseline to $count" >&2
      exit 1
    fi
    echo "$count" >"$baseline_file"
    echo "check-dup-crates: baseline set to $count"
    ;;
  *)
    echo "usage: scripts/check-dup-crates.sh [check|update]" >&2
    exit 2
    ;;
esac
