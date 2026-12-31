#!/usr/bin/env bash
set -euo pipefail

base="$1"
sha="$2"
strip_versions() {
  case "$1" in
    Cargo.lock | */Cargo.lock)
      awk '
        function flush() {
          if (!src) gsub(/\nversion = "[^"]*"/, "", blk)
          printf "%s", blk
          blk = ""; src = 0
        }
        /^\[\[package\]\]/ { flush() }
        { blk = blk $0 "\n" }
        /^source = / { src = 1 }
        END { flush() }'
      ;;
    *)
      awk '
        /^[[:space:]]*\[/ { sec = $0; gsub(/[[:space:]]|#.*/, "", sec) }
        (sec == "[package]" || sec == "[workspace.package]") && /^[[:space:]]*version[[:space:]]*(\.[[:space:]]*workspace[[:space:]]*)?=/ { next }
        /(^|[{,[:space:]])path[[:space:]]*=/ { gsub(/,?[[:space:]]*version[[:space:]]*=[[:space:]]*"[^"]*"/, "") }
        { print }'
      ;;
  esac
}

manifest_at() {
  git show "$1:$2" 2>/dev/null | strip_versions "$2" || true
}

beyond_versions() {
  local path
  while IFS= read -r path; do
    [ -n "$path" ] || continue
    case "$path" in
      Cargo.toml | */Cargo.toml | Cargo.lock | */Cargo.lock)
        if git cat-file -e "$base:$path" 2>/dev/null && git cat-file -e "$sha:$path" 2>/dev/null &&
          [ "$(manifest_at "$base" "$path")" = "$(manifest_at "$sha" "$path")" ]; then
          continue
        fi
        ;;
    esac
    printf '%s\n' "$path"
  done
}

changed="$(git diff --name-only "$base" "$sha" | beyond_versions)"

dependency_tables() {
  manifest_at "${1%%:*}" "${1#*:}" | awk '
    /^[[:space:]]*\[/ { keep = ($0 ~ /dependencies/ || $0 ~ /^[[:space:]]*\[(patch|replace)/) }
    keep && !/^[[:space:]]*(#|$)/
  '
}

lint_tables() {
  git show "$1" 2>/dev/null | awk '
    /^[[:space:]]*\[/ { keep = ($0 ~ /^[[:space:]]*\[(workspace\.)?lints/) }
    keep && !/^[[:space:]]*(#|$)/
  ' || true
}

dependencies_changed() {
  local manifest
  while IFS= read -r manifest; do
    [ -n "$manifest" ] || continue
    if ! git cat-file -e "$base:$manifest" 2>/dev/null; then
      continue
    fi
    if ! git cat-file -e "$sha:$manifest" 2>/dev/null; then
      return 0
    fi
    [ "$(dependency_tables "$base:$manifest")" = "$(dependency_tables "$sha:$manifest")" ] || return 0
  done < <(grep -E '(^|/)Cargo\.toml$' <<<"$changed" || true)
  return 1
}

clippy_workspace=""
if grep -qE '^(rust-toolchain(\.toml)?|\.cargo/.*|clippy\.toml|\.config/lint-baseline\.json)$' <<<"$changed"; then
  clippy_workspace="lint config"
fi
if grep -qx 'Cargo.toml' <<<"$changed" && [ "$(lint_tables "$base:Cargo.toml")" != "$(lint_tables "$sha:Cargo.toml")" ]; then
  clippy_workspace="workspace lints"
fi
if dependencies_changed; then
  clippy_workspace="dependencies"
fi

meta="$(cargo metadata --no-deps --format-version 1 --locked)"
selection="$(printf '%s\n' "$meta" | jq -r --arg root "$PWD/" --arg files "$changed" '
  (.packages | map({name, dir: (.manifest_path | sub("/Cargo.toml$"; "/") | ltrimstr($root)), deps: [.dependencies[] | select(.path != null) | .name]})
    | if any(.[]; .dir | startswith("/")) then error("manifest outside the snapshot") else . end) as $pkgs
  | ($files | split("\n") | map(select(length > 0))) as $fs
  | [$fs[] as $f | [$pkgs[] | select(.dir as $d | $f | startswith($d))] | max_by(.dir | length) | .name? // empty] | unique as $changed
  | $changed[]
')"

if [ -n "$clippy_workspace" ]; then
  echo "clippy workspace $clippy_workspace"
else
  awk 'NF { print "clippy crate " $1 }' <<<"$selection"
fi
