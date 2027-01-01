#!/usr/bin/env bash
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
. scripts/sccache-env.sh

for arg in "$@"; do
  case "$arg" in
    --include-deps) echo "test-changed: reverse deps are always included; drop --include-deps" >&2; exit 2 ;;
  esac
done

base="$(git merge-base "${BASE:-origin/main}" HEAD)"
index="$(mktemp)"
trap 'rm -f "$index"' EXIT
cp "$(git rev-parse --git-path index)" "$index"
GIT_INDEX_FILE="$index" git add -A
worktree="$(git commit-tree "$(GIT_INDEX_FILE="$index" git write-tree)" -p HEAD -m "working tree")"
mapfile -t crates < <(./scripts/prepush-scope.sh "$base" "$worktree" | awk '$1 == "crate" && $3 == "for=test" { print $2 }')

if [ "${#crates[@]}" -eq 0 ]; then
  echo "no crate affected since $base; nothing to test"
  exit 0
fi

args=()
for crate in "${crates[@]}"; do
  args+=(-p "$crate")
done
echo "==> nextest for: ${crates[*]}"
cargo-slot nextest run --all-features --no-fail-fast "${args[@]}" "$@"
