#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

scripts/install-lint-tools.sh --check typos taplo cargo-machete

rc=0
if [ "$#" -gt 0 ]; then
  typos --force-exclude -- "$@" || rc=1
  tomls=()
  for f in "$@"; do
    case "$f" in *.toml) tomls+=("$f") ;; esac
  done
  if [ "${#tomls[@]}" -gt 0 ]; then
    taplo fmt --check "${tomls[@]}" || rc=1
  fi
else
  typos || rc=1
  taplo fmt --check || rc=1
fi

crates=()
while IFS= read -r manifest; do
  crates+=("$(dirname "$manifest")")
done < <(git ls-files 'projects/*Cargo.toml' | grep -v '^projects/workspace-hack/')
cargo machete "${crates[@]}" || rc=1

exit "$rc"
