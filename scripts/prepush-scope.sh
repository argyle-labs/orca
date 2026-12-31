#!/usr/bin/env bash
set -euo pipefail

base="$1"
sha="$2"
changed="$(git diff --name-only "$base" "$sha")"

dependency_tables() {
  git show "$1" 2>/dev/null | awk '
    /^[[:space:]]*\[/ { keep = ($0 ~ /dependencies/ || $0 ~ /^[[:space:]]*\[(patch|replace)/) }
    keep && !/^[[:space:]]*(#|$)/
  ' || true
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
test_workspace=""
if grep -qE '^(rust-toolchain(\.toml)?|\.cargo/.*|clippy\.toml|\.config/lint-baseline\.json)$' <<<"$changed"; then
  clippy_workspace="lint config"
fi
if grep -qx 'Cargo.toml' <<<"$changed" && [ "$(lint_tables "$base:Cargo.toml")" != "$(lint_tables "$sha:Cargo.toml")" ]; then
  clippy_workspace="workspace lints"
fi
if dependencies_changed; then
  clippy_workspace="dependencies"
  test_workspace="dependencies"
fi

meta="$(cargo metadata --no-deps --format-version 1 --locked)"
selection="$(printf '%s\n' "$meta" | jq -r --arg root "$PWD/" --arg files "$changed" '
  (.packages | map({name, dir: (.manifest_path | sub("/Cargo.toml$"; "/") | ltrimstr($root)), deps: [.dependencies[] | select(.path != null) | .name]})
    | if any(.[]; .dir | startswith("/")) then error("manifest outside the snapshot") else . end) as $pkgs
  | ($files | split("\n") | map(select(length > 0))) as $fs
  | [$fs[] as $f | [$pkgs[] | select(.dir as $d | $f | startswith($d))] | max_by(.dir | length) | .name? // empty] | unique as $changed
  | [$pkgs[] | select(.name as $n | $changed | index($n) | not) | select(any(.deps[]; . as $d | $changed | index($d))) | .name] | unique as $direct
  | ($changed | map("changed " + .)[]), ($direct | map("dependent " + .)[])
')"

if [ -n "$clippy_workspace" ]; then
  echo "clippy workspace $clippy_workspace"
else
  awk '$1 == "changed" { print "clippy crate " $2 }' <<<"$selection"
fi
if [ -n "$test_workspace" ]; then
  echo "test workspace $test_workspace"
else
  awk 'NF { print "test crate " $2 }' <<<"$selection"
fi
