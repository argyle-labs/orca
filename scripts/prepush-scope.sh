#!/usr/bin/env bash
set -euo pipefail

base="$1"
sha="$2"
actions_dir="${ORCA_ACTIONS_DIR:-$(dirname "$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --path-format=absolute --git-common-dir)")/../.github}"
manifest_inputs="$actions_dir/.github/actions/crate-hashes/manifest-inputs.sh"
[ -f "$manifest_inputs" ] || {
  echo "prepush-scope: $manifest_inputs not found; check out argyle-labs/.github beside orca or set ORCA_ACTIONS_DIR" >&2
  exit 1
}

strip_versions() {
  bash "$manifest_inputs" strip_versions "$1"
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

root_tables() {
  git show "$1:Cargo.toml" 2>/dev/null | awk -v want="$2" '
    /^[[:space:]]*\[/ { keep = ($0 ~ want) }
    keep && !/^[[:space:]]*(#|$)/
  ' || true
}

root_changed() {
  grep -qx 'Cargo.toml' <<<"$changed" && [ "$(root_tables "$base" "$1")" != "$(root_tables "$sha" "$1")" ]
}

grow="def grow(f): ([.[], (.[] | f)] | unique) as \$n | if (\$n | length) == length then . else (\$n | grow(f)) end;"

resolved_graph() {
  cargo metadata --format-version 1 --locked --manifest-path "$1/Cargo.toml" | jq "$grow"'
    (.packages | map({key: .id, value: ({name, source, edition, rust_version, links} + if .source == null then {} else {version} end)}) | from_entries) as $pkgs
    | (.resolve.nodes | map({key: .id, value: .}) | from_entries) as $nodes
    | [.workspace_members[] as $m
        | {key: $pkgs[$m].name,
           value: ([$m] | grow($nodes[.].deps[].pkg) | map($pkgs[.] + {features: $nodes[.].features}) | sort_by(.name, .source))}]
    | from_entries
  '
}

changed_profile_tables() {
  local rev
  for rev in "$base" "$sha"; do
    root_tables "$rev" '^[[:space:]]*\\[profile' | awk '/^[[:space:]]*\[/ { h = $0; next } { print h "\t" $0 }'
  done | sort | uniq -u | cut -f1 | sort -u | jq -R . | jq -s .
}

scope_reason=""
if grep -qE '^(rust-toolchain(\.toml)?|\.cargo/.*|clippy\.toml|\.config/lint-baseline\.json)$' <<<"$changed"; then
  scope_reason="lint config applies to every crate"
fi
if root_changed '^[[:space:]]*\\[(workspace\\.)?lints'; then
  scope_reason="workspace lints apply to every crate"
fi

graph_changed="[]"
if grep -qE '^Cargo\.(toml|lock)$' <<<"$changed"; then
  base_tree="$(mktemp -d)"
  trap 'rm -rf "$base_tree"' EXIT
  git archive "$base" | tar -x -C "$base_tree"
  new_graph="$(resolved_graph "$PWD")"
  profiles="$(changed_profile_tables)"
  if jq -e 'any(.[]; test("^\\[profile\\.[^.]+\\.package\\.\"[^*\"]+\"\\]$") | not)' <<<"$profiles" >/dev/null; then
    scope_reason="profile settings apply to every crate"
  fi
  graph_changed="$(jq -n --argjson old "$(resolved_graph "$base_tree")" --argjson new "$new_graph" --argjson profiles "$profiles" '
    ($profiles | map(capture("package\\.\"(?<n>[^\"]+)\"").n)) as $tuned
    | [$new | to_entries[] | select(.value != $old[.key] or any(.value[]; .name as $n | $tuned | index($n))) | .key]
  ')"
fi

meta="$(cargo metadata --no-deps --format-version 1 --locked)"
selection="$(printf '%s\n' "$meta" | jq -r --arg root "$PWD/" --arg files "$changed" --argjson graph "$graph_changed" --arg every "$scope_reason" "$grow"'
  (.packages | map({name, dir: (.manifest_path | sub("/Cargo.toml$"; "/") | ltrimstr($root)), deps: [.dependencies[] | select(.path != null) | .name]})
    | if any(.[]; .dir | startswith("/")) then error("manifest outside the snapshot") else . end) as $pkgs
  | ($files | split("\n") | map(select(length > 0))) as $fs
  | if $every != "" then [$pkgs[].name]
    else [$fs[] as $f | [$pkgs[] | select(.dir as $d | $f | startswith($d))] | max_by(.dir | length) | .name? // empty] + $graph
      | grow(. as $d | $pkgs[] | select(.deps | index($d)) | .name)
    end
  | .[]
')"

if [ -n "$scope_reason" ]; then
  echo "scope workspace $scope_reason"
fi
awk 'NF { print "clippy crate " $1 }' <<<"$selection"
