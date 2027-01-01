#!/usr/bin/env bash
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
. scripts/sccache-env.sh

base="$(git merge-base "${BASE:-origin/main}" HEAD)"
mapfile -t crates < <(./scripts/prepush-scope.sh "$base" HEAD | awk '$1 == "crate" && $3 == "for=test" { print $2 }')

if [ "${#crates[@]}" -eq 0 ]; then
  echo "no crate affected since $base; nothing to test"
  exit 0
fi

args=()
for crate in "${crates[@]}"; do
  args+=(-p "$crate")
done
echo "==> nextest for: ${crates[*]}"
cargo-slot nextest run --no-fail-fast "${args[@]}" "$@"
