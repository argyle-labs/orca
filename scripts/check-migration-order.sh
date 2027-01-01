#!/usr/bin/env bash
set -euo pipefail
base="$1"
head="${2:-HEAD}"
dir=projects/db/migrations
stamps() { git ls-tree --name-only "$1" -- "$dir/" | sed -n -E 's|.*/([0-9]{14})__.*|\1|p' | sort -u; }
newest="$(stamps "$base" | tail -1)"
[ -n "$newest" ] || exit 0
stale="$(comm -13 <(stamps "$base") <(stamps "$head") | awk -v newest="$newest" '$1 <= newest')"
if [ -n "$stale" ]; then
  echo "check-migration-order: migrations $(tr '\n' ' ' <<<"$stale")are not newer than $newest, the newest on $base; regenerate them with a later timestamp" >&2
  exit 1
fi
echo "check-migration-order: clean"
