#!/usr/bin/env bash

set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/release-lib.sh"
cd "$REPO_ROOT"

: "${RELEASE_REPO:=argyle-labs/orca}"
: "${GITEA_API:=https://gitea.scottkey.me/api/v1}"
RELEASES_API="${GITEA_API}/repos/${RELEASE_REPO}/releases"

DRY_RUN=0

gitea_token() {
  local id
  id="$(orca secrets list --name gitea.api.token 2>/dev/null | grep -v jemalloc | jq -r '.items[0].id')"
  orca secrets reveals create --id "$id" --reason "scripts/release-local.sh" 2>/dev/null | grep -v jemalloc | jq -r .value.value
}

gitea() {
  local method="$1" url="$2"; shift 2
  curl -fsS -X "$method" -H "Authorization: token ${GITEA_TOKEN}" \
    -H "Content-Type: application/json" "$@" "$url"
}

plain_version() {
  local v="${1#v}"
  [[ "$v" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "'$1' is not a plain version X.Y.Z"
  echo "$v"
}

latest_plain_tag() {
  git tag -l 'v[0-9]*' | { grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' || true; } | sort -V | tail -1
}

next_version() {
  local latest major minor patch
  latest=$(latest_plain_tag)
  IFS='.' read -r major minor patch <<< "${latest:-v0.0.0}"
  major=${major#v}
  case "$1" in
    major) major=$((major+1)); minor=0; patch=0 ;;
    minor) minor=$((minor+1)); patch=0 ;;
    patch) patch=$((patch+1)) ;;
    *) die "bump must be patch|minor|major" ;;
  esac
  echo "${major}.${minor}.${patch}"
}

changelog() {
  local prev="$1" tag="$2" commit="$3" range commits
  if [ -z "$prev" ]; then range="$commit"; else range="${prev}..${commit}"; fi
  commits=$(git log "$range" --pretty=format:"%s" | { grep -v '^chore: release v' || true; } | head -100)
  section() {
    local title="$1" items="" prefix; shift
    for prefix in "$@"; do
      items+="$(grep -i "^${prefix}[:(]" <<< "$commits" | sed 's/^/- /' || true)"$'\n'
    done
    [ -z "$(tr -d '[:space:]' <<< "$items")" ] || printf "### %s\n%s\n" "$title" "$items"
  }
  printf "## What's Changed\n\n"
  section 'Features'    feat feature
  section 'Bug Fixes'   fix bug
  section 'Performance' perf
  section 'Refactoring' refactor refact
  section 'Build / CI'  build ci chore
  section 'Docs'        docs
  printf "\n## Installation\n\n\`\`\`sh\n"
  printf "curl -fsSL https://github.com/%s/releases/download/%s/install.sh | sh -s -- --version %s\n" "$RELEASE_REPO" "$tag" "$tag"
  printf "\`\`\`\n"
  [ -z "$prev" ] || printf "\n**Full diff:** [%s → %s](https://github.com/%s/compare/%s...%s)\n" "$prev" "$tag" "$RELEASE_REPO" "$prev" "$tag"
}

cmd_draft() {
  local bump="${1:-patch}" version tag prev commit body drafts id
  git fetch --quiet --tags origin main
  commit=$(git rev-parse origin/main)
  version=$(next_version "$bump")
  tag="v${version}"
  prev=$(latest_plain_tag)
  body=$(changelog "$prev" "$tag" "$commit")
  log "draft prerelease ${tag} @ ${commit} (previous: ${prev:-none})"
  if [ "$DRY_RUN" = 1 ]; then
    log "[dry-run] would replace every draft with ${tag}"
    printf '%s\n' "$body"
    return
  fi
  GITEA_TOKEN=$(gitea_token)
  drafts=$(gitea GET "${RELEASES_API}?draft=true&limit=50" | jq -r '.[] | select(.draft) | .id')
  for id in $drafts; do
    gitea DELETE "${RELEASES_API}/${id}" >/dev/null
    log "deleted draft id=${id}"
  done
  id=$(jq -n --arg tag "$tag" --arg name "${RELEASE_REPO##*/} ${tag}" --arg body "$body" --arg target "$commit" \
      '{tag_name:$tag, target_commitish:$target, name:$name, body:$body, prerelease:true, draft:true}' \
    | gitea POST "$RELEASES_API" -d @- | jq -r '.id')
  if [ -z "$id" ] || [ "$id" = null ]; then die "draft ${tag} was not created"; fi
  log "draft ${tag} id=${id}"
}

cmd_publish() {
  local version tag id
  version=$(plain_version "${1:-}")
  tag="v${version}"
  GITEA_TOKEN=$(gitea_token)
  id=$(gitea GET "${RELEASES_API}?draft=true&limit=50" \
    | jq -r --arg tag "$tag" '[.[] | select(.draft and .tag_name == $tag)][0].id // empty')
  [ -n "$id" ] || die "no draft release ${tag}; run: release-local.sh draft"
  if [ "$DRY_RUN" = 1 ]; then
    log "[dry-run] would publish draft ${tag} (id=${id}) as a prerelease"
    return
  fi
  jq -n '{draft:false, prerelease:true}' | gitea PATCH "${RELEASES_API}/${id}" -d @- >/dev/null
  log "published ${tag} as a prerelease; CI release.yml builds and attaches the assets"
}

cmd_promote() {
  local version
  version=$(plain_version "${1:-}")
  if [ "$DRY_RUN" = 1 ]; then
    orca release promote --version "$version" --dry-run
  else
    orca release promote --version "$version"
  fi
}

usage() {
  cat <<'EOF'
usage: release-local.sh <command> [args] [--dry-run]

commands:
  draft [patch|minor|major]   replace every draft with a draft prerelease of the
                              next plain vX.Y.Z at origin/main (default: patch)
  publish <x.y.z>             publish that draft as a prerelease (beta); CI
                              builds and attaches the assets
  promote <x.y.z>             run `orca release promote` for that version,
                              clearing the prerelease flag (stable), no rebuild
  help, -h, --help            show this message

--dry-run prints what each command would do and changes nothing.

env knobs:
  RELEASE_REPO                Gitea owner/repo (default: argyle-labs/orca)
  GITEA_API                   Gitea API base (default: https://gitea.scottkey.me/api/v1)
EOF
}

args=()
for a in "$@"; do
  if [ "$a" = "--dry-run" ]; then DRY_RUN=1; else args+=("$a"); fi
done
set -- ${args[@]+"${args[@]}"}

case "${1:-}" in
  draft)           shift; cmd_draft "$@" ;;
  publish)         shift; cmd_publish "$@" ;;
  promote)         shift; cmd_promote "$@" ;;
  help|-h|--help)  usage ;;
  "")              usage; exit 1 ;;
  *)               echo "unknown command: $1" >&2; echo >&2; usage; exit 1 ;;
esac
