#!/usr/bin/env bash
# Publishes every publishable workspace crate to the `gitea` registry (defined
# in .cargo/config.toml) in dependency order (normal + build edges; dev deps
# are stripped on publish). Exists instead of `cargo publish --workspace`
# because that aborts on a version already in the registry; here an existing
# version is skipped, so a rerun after a partial failure resumes where it
# stopped.
#
# Requires CARGO_REGISTRIES_GITEA_TOKEN ("Bearer <token>", used by cargo and the
# packages API) and ORCA_RELEASE_VERSION (the tag version); fails if the workspace version
# differs, so an unbumped tree can't skip every crate as already published.
# `--dry-run` prints the order and each crate's index state without publishing.
# After each publish the index is polled with exponential backoff:
# PUBLISH_INDEX_WAIT_SECS (default 1200) total, starting at
# PUBLISH_INDEX_WAIT_INITIAL_SECS (5), capped at PUBLISH_INDEX_WAIT_CAP_SECS (120).
set -euo pipefail

cd "$(dirname "$0")/.."
dry_run=false
[ "${1:-}" = "--dry-run" ] && dry_run=true

index="${CARGO_REGISTRIES_GITEA_INDEX:-$(sed -n '/^\[registries.gitea\]/,/^\[/s/^index = "\(.*\)"$/\1/p' .cargo/config.toml)}"
index="${index#sparse+}"
[ -n "$index" ] || { echo "no [registries.gitea] index configured" >&2; exit 1; }

ws_version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
if [ -n "${ORCA_RELEASE_VERSION:-}" ]; then
  [ "$ws_version" = "$ORCA_RELEASE_VERSION" ] || { echo "workspace version $ws_version != release version $ORCA_RELEASE_VERSION" >&2; exit 1; }
elif ! $dry_run; then
  echo "ORCA_RELEASE_VERSION not set" >&2; exit 1
fi

meta="$(cargo metadata --format-version 1 --no-deps --locked)"

offver="$(jq -r --arg v "$ws_version" '
  .workspace_members as $m
  | .packages[] | select(.id as $id | $m | index($id))
  | select(.publish | index("gitea")) | select(.version != $v)
  | "\(.name) \(.version)"' <<<"$meta")"
[ -z "$offver" ] || { echo "publishable crates not on workspace version $ws_version:" >&2; echo "$offver" >&2; exit 1; }

# name<TAB>version, publishable members only, dependencies before dependents.
order="$(jq -r '
  .workspace_members as $m
  | [.packages[] | select(.id as $id | $m | index($id))
     ] as $all
  | ($all | map(.name)) as $members
  | [$all[] | select(.publish | index("gitea"))] as $ws
  | ($ws | map(.name)) as $names
  | ($ws | map({key: .name, value: [.dependencies[]
       | select(.path != null and .kind != "dev")
       | .name | select(. as $d | $members | index($d))] | unique}) | from_entries) as $g
  | ([$g | to_entries[] | .key as $k | .value[]
       | select(. as $d | $names | index($d) | not) | "\($k) -> \(.)"]) as $bad
  | if ($bad | length) > 0
    then error("publishable crates depend on unpublishable members: \($bad | join(", "))")
    else . end
  | ($ws | map({key: .name, value: .version}) | from_entries) as $ver
  | def drain($done):
      ([$g | to_entries[] | select((.key as $k | $done | index($k)) | not)
            | select(all(.value[]; . as $d | $done | index($d))) | .key] | sort) as $ready
      | if ($ready | length) == 0 then $done else drain($done + $ready) end;
    drain([]) as $placed
  | if ($placed | length) != ($g | length)
    then error("dependency cycle among: \($g | keys - $placed | join(" "))")
    else $placed[] | [., $ver[.]] | @tsv end' <<<"$meta")"

# Sparse index path: 1/, 2/, 3/<c>/, else <ab>/<cd>/ (lowercased).
index_path() {
  local n
  n="$(tr '[:upper:]' '[:lower:]' <<<"$1")"
  case ${#n} in
    1) echo "1/$n" ;;
    2) echo "2/$n" ;;
    3) echo "3/${n:0:1}/$n" ;;
    *) echo "${n:0:2}/${n:2:2}/$n" ;;
  esac
}

# Sets $index_code, $index_versions and $index_parse_ok. The index is public (config.json has
# "auth-required": false), so it is read anonymously.
index_lookup() {
  local name="$1" body
  body="$(mktemp)"
  index_code="$(curl -sS -o "$body" -w '%{http_code}' "${index%/}/$(index_path "$name")" || true)"
  index_code="${index_code:-000}"
  index_versions=""
  index_parse_ok=true
  if [ "$index_code" = 200 ]; then
    # Slurp: jq 1.6 (Debian bookworm, the CI image) bases `-e` on the LAST
    # input line only, so a per-line select misses any version not listed last.
    if ! index_versions="$(jq -rs 'map(.vers) | join(" ")' "$body" 2>&1)"; then
      echo "index entry for $name is not valid JSON: $index_versions" >&2
      index_versions=""
      index_parse_ok=false
    fi
  fi
  rm -f "$body"
}

# Returns 0 = listed, 1 = not listed, 2 = unknown (other HTTP code or bad JSON).
published() {
  local name="$1" version="$2"
  index_lookup "$name"
  case "$index_code" in
    200)
      $index_parse_ok || return 2
      [[ " $index_versions " == *" $version "* ]] ;;
    404) return 1 ;;
    *) return 2 ;;
  esac
}

# HTTP status of the Gitea packages API for name/version; informational only,
# since dependents resolve against the index.
package_api_code() {
  local api="${index%/}" code
  api="${api%%/api/packages/*}/api/v1/packages/${api##*/api/packages/}"
  api="${api%/cargo}/cargo/$1/$2"
  code="$(printf '%s\n' "${CARGO_REGISTRIES_GITEA_TOKEN:+Authorization: $CARGO_REGISTRIES_GITEA_TOKEN}" \
    | curl -sS -o /dev/null -w '%{http_code}' -H @- "$api" || true)"
  echo "${code:-000}"
}

matching_versions() {
  local v out=""
  for v in $index_versions; do
    [[ "$v" == "$1"* ]] && out+="${out:+ }$v"
  done
  echo "${out:-none}"
}

# Exponential backoff until the version is in the index or the budget runs out.
wait_for_index() {
  local name="$1" version="$2" waited=0 delay="$index_wait_initial" attempt=0
  while :; do
    attempt=$((attempt + 1))
    local status=0
    published "$name" "$version" || status=$?
    if [ "$status" -eq 0 ]; then
      echo "index   $name $version visible (attempt $attempt, ${waited}s)"
      return 0
    fi
    echo "wait    $name $version attempt $attempt ${waited}s: index HTTP $index_code, matching [$(matching_versions "$version")]; packages API HTTP $(package_api_code "$name" "$version")"
    [ "$waited" -ge "$index_wait_max" ] && return 1
    sleep "$delay"
    waited=$((waited + delay))
    delay=$((delay * 2))
    [ "$delay" -gt "$index_wait_cap" ] && delay="$index_wait_cap"
  done
}

positive_int() {
  [[ "$2" =~ ^[0-9]+$ && $((10#$2)) -gt 0 ]] || { echo "$1 must be a positive integer, got '$2'" >&2; exit 1; }
  echo "$((10#$2))"
}
index_wait_max="$(positive_int PUBLISH_INDEX_WAIT_SECS "${PUBLISH_INDEX_WAIT_SECS:-1200}")"
index_wait_initial="$(positive_int PUBLISH_INDEX_WAIT_INITIAL_SECS "${PUBLISH_INDEX_WAIT_INITIAL_SECS:-5}")"
index_wait_cap="$(positive_int PUBLISH_INDEX_WAIT_CAP_SECS "${PUBLISH_INDEX_WAIT_CAP_SECS:-120}")"

while IFS=$'\t' read -r name version; do
  status=0
  published "$name" "$version" || status=$?
  if [ "$status" -eq 2 ]; then
    echo "index lookup for $name failed (HTTP $index_code)" >&2; exit 1
  elif [ "$status" -eq 0 ]; then
    echo "skip    $name $version (already in registry)"
  elif $dry_run; then
    echo "would   $name $version"
  else
    echo "publish $name $version"
    # CI built and tested this commit; skip cargo's rebuild of each package.
    if out="$(cargo publish --locked --no-verify --registry gitea -p "$name" 2>&1)"; then
      printf '%s\n' "$out"
    else
      printf '%s\n' "$out" >&2
      grep -qiE "already exists|409 Conflict" <<<"$out" || exit 1
      echo "skip    $name $version (registry has it; waiting for the index)"
    fi
    # Dependents resolve against the index; wait until this version is visible.
    wait_for_index "$name" "$version" \
      || { echo "$name $version not in index after ${index_wait_max}s" >&2; exit 1; }
  fi
done <<<"$order"
