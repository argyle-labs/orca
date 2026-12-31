#!/bin/sh
set -eu
target=$1
kept=$(grep -oE -- '-[0-9a-f]{16}' "$2" | sort -u)
find "$target" -mindepth 3 -maxdepth 4 \( -path '*/.fingerprint/*' -o -path '*/build/*' -o -path '*/deps/*' \) -prune -print |
  while IFS= read -r unit; do
    name=${unit##*/}
    name=${name%%.*}
    printf '%s\n' "$kept" | grep -qx -- "-${name##*-}" || rm -rf "$unit"
  done
