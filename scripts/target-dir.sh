#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
dir="$(cargo metadata --format-version 1 --no-deps --locked | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
[ -n "$dir" ] || { echo "target-dir: could not resolve the cargo target dir" >&2; exit 1; }
echo "$dir"
