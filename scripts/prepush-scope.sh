#!/usr/bin/env bash
set -euo pipefail

. "$(dirname "${BASH_SOURCE[0]}")/prepush-gate-lib.sh"

base="$1"
sha="$2"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
sibling_actions="$(dirname "$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)")/../.github/.github/actions"
if [ -n "${ORCA_ACTIONS_DIR:-}" ]; then
  actions="$ORCA_ACTIONS_DIR/.github/actions"
elif [ -d "$sibling_actions/crate-hashes" ]; then
  actions="$sibling_actions"
else
  cache="${XDG_CACHE_HOME:-$HOME/.cache}/orca/argyle-labs-github"
  origin="$(git -C "$here" remote get-url origin)"
  if [ -d "$cache/.git" ]; then
    git -C "$cache" pull -q --ff-only || echo "prepush-scope: could not refresh $cache; using it as is" >&2
  else
    git clone -q --depth 1 "${origin%/*}/.github.git" "$cache"
  fi
  actions="$cache/.github/actions"
fi
manifest_inputs="$actions/crate-hashes/manifest-inputs.sh"
embeds_script="$actions/crate-hashes/embeds.sh"
for script in "$manifest_inputs" "$embeds_script"; do
  [ -f "$script" ] || {
    echo "prepush-scope: $script not found" >&2
    exit 1
  }
done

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

jq_lib="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
scope_jq() { jq -L "$jq_lib" "${@:1:$#-1}" "include \"prepush-scope\"; ${*: -1}"; }
toolchain="${RUSTUP_TOOLCHAIN:-}"
if [ -z "$toolchain" ] && [ -f rust-toolchain.toml ]; then
  toolchain="$(sed -n -E "s/^[[:space:]]*channel[[:space:]]*=[[:space:]]*[\"']([^\"']+)[\"'].*/\1/p" rust-toolchain.toml)"
fi

resolved_graph() {
  local meta errors
  errors="$(mktemp)"
  meta="$(
    [ -z "$toolchain" ] || export RUSTUP_TOOLCHAIN="$toolchain"
    gate_cargo metadata --format-version 1 --locked --manifest-path "$1/Cargo.toml" 2>"$errors"
  )" || {
    printf 'cargo metadata failed at %s: %s\n' "$2" "$(tail -1 "$errors")" >&2
    rm -f "$errors"
    return 1
  }
  rm -f "$errors"
  scope_jq resolved_graph <<<"$meta"
}

extract_base_manifests() {
  local paths
  mapfile -t paths < <(git ls-tree -r --name-only "$base" |
    grep -E '^(Cargo\.lock|rust-toolchain\.toml|\.cargo/.*)$|(^|/)(Cargo\.toml|src/(lib|main)\.rs|src/bin/[^/]+\.rs|src/bin/[^/]+/main\.rs|build\.rs)$')
  git archive "$base" -- "${paths[@]}" | tar -x -C "$1"
}

changed_profile_tables() {
  local rev
  for rev in "$base" "$sha"; do
    root_tables "$rev" '^[[:space:]]*\\[profile' | awk '/^[[:space:]]*\[/ { h = $0; next } { print h "\t" $0 }'
  done | sort | uniq -u | cut -f1 | sort -u | jq -R . | jq -s .
}

every_clippy=""
every_crate=""
if grep -qE '^(clippy\.toml|\.config/lint-baseline\.json)$' <<<"$changed"; then
  every_clippy="lint config applies to every crate"
fi
if root_changed '^[[:space:]]*\\[(workspace\\.)?lints'; then
  every_clippy="workspace lints apply to every crate"
fi
if grep -qE '^(rust-toolchain(\.toml)?|\.cargo/.*)$' <<<"$changed"; then
  every_crate="toolchain or cargo config applies to every crate"
fi

graph_changed="[]"
if grep -qE '^Cargo\.(toml|lock)$' <<<"$changed"; then
  base_tree="$(mktemp -d)"
  trap 'rm -rf "$base_tree"' EXIT
  extract_base_manifests "$base_tree"
  profiles="$(changed_profile_tables)"
  if jq -e 'any(.[]; test("^\\[profile\\.[^.]+\\.package\\.(\"[^*\"]+\"|[A-Za-z0-9_-]+)\\]$") | not)' <<<"$profiles" >/dev/null; then
    every_crate="profile settings apply to every crate"
  fi
  if resolved_graph "$base_tree" base >"$base_tree/old-graph.json" && resolved_graph "$PWD" HEAD >"$base_tree/new-graph.json"; then
    graph_changed="$(jq -n --slurpfile old "$base_tree/old-graph.json" --slurpfile new "$base_tree/new-graph.json" --argjson profiles "$profiles" '
      ($profiles | map(capture("package\\.\"?(?<n>[^\"\\]]+)").n)) as $tuned
      | $old[0] as $old
      | [$new[0] | to_entries[] | select(.value != $old[.key] or any(.value[]; .name as $n | $tuned | index($n))) | .key]
    ')"
  else
    every_crate="the resolved dependency graph could not be compared"
  fi
fi

meta="$(gate_cargo metadata --no-deps --format-version 1 --locked)"
embeds="$(scope_jq -r --arg root "$PWD/" members_tsv <<<"$meta" | bash "$embeds_script")"
selection="$(printf '%s\n' "$meta" | scope_jq -r --arg root "$PWD/" --arg files "$changed" --argjson graph "$graph_changed" --arg embeds "$embeds" \
  --arg every_clippy "$every_clippy" --arg every_crate "$every_crate" selection)"

if [ -n "$every_crate" ]; then
  echo "scope for=clippy,test $every_crate"
elif [ -n "$every_clippy" ]; then
  echo "scope for=clippy $every_clippy"
fi
[ -z "$selection" ] || printf '%s\n' "$selection"
