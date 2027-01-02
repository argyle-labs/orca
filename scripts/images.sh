#!/usr/bin/env bash
set -euo pipefail

. "$(dirname "${BASH_SOURCE[0]}")/release-lib.sh"

IMAGES_DIR="$REPO_ROOT/images"
OUT_DIR="$DIST_DIR/images"

usage() {
  echo "usage: scripts/images.sh list" >&2
  echo "       scripts/images.sh build <name> --binary <path> --version <version>" >&2
  echo "       scripts/images.sh check <name>" >&2
  exit 2
}

manifest() {
  local name="$1" file="$IMAGES_DIR/$1/image.toml" line json='{}'
  local assignment='^([a-z]+) = (.+)$'
  [[ "$name" =~ ^[a-z0-9-]+$ ]] && [ -f "$file" ] || die "no image '$name'"
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    [[ "$line" =~ $assignment ]] || die "$file: cannot read '$line'"
    json="$(jq -c --arg key "${BASH_REMATCH[1]}" --argjson value "${BASH_REMATCH[2]}" \
      'if has($key) then error("duplicate \($key)") else .[$key] = $value end' <<<"$json")" || die "$file: bad '$line'"
  done <"$file"
  jq -ce --arg name "$name" '
    def subset($allowed): type == "array" and length > 0 and (. - $allowed) == [];
    if (keys == ["binary", "description", "outputs", "platforms"])
      and (.description | type == "string" and . != "")
      and (.binary | type == "string" and test("^orca-[a-z0-9_-]+$"))
      and (.platforms | subset(["linux/amd64"]))
      and (.outputs | subset(["oci", "rootfs"]) and index("oci") != null)
    then {name: $name, image: (if $name == "orca" then $name else "orca-\($name)" end)} + .
    else error("keys are description, binary, platforms, outputs with known values") end' <<<"$json" ||
    die "$file is invalid"
}

field() {
  jq -r ".$2" <<<"$1"
}

has_rootfs() {
  jq -e '.outputs | index("rootfs") != null' <<<"$1" >/dev/null
}

label() {
  docker image inspect --format "{{index .Config.Labels \"org.opencontainers.image.$2\"}}" "$1"
}

list() {
  local file all='[]' one
  for file in "$IMAGES_DIR"/*/image.toml; do
    one="$(manifest "$(basename "$(dirname "$file")")")"
    all="$(jq -c --argjson one "$one" '. + [$one]' <<<"$all")"
  done
  echo "$all"
}

make_workdir() {
  work="$(mktemp -d)"
  trap 'rm -rf "${work:?}"' EXIT
}

build() {
  local name="$1" binary="" version="" spec image ref rootfs
  shift
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --binary) binary="${2:?}"; shift 2 ;;
      --version) version="${2:?}"; shift 2 ;;
      *) usage ;;
    esac
  done
  [ -n "$binary" ] && [ -n "$version" ] || usage
  [ -f "$binary" ] || die "no binary at $binary"
  require_plain_tag "$version"
  version="${version#v}"
  spec="$(manifest "$name")"
  image="$(field "$spec" image)"

  make_workdir
  install -m 0755 "$binary" "$work/orca"
  mkdir -p "$OUT_DIR"

  local args=(
    --file "$IMAGES_DIR/$name/Containerfile"
    --build-context "release=$work"
    --platform "$(jq -r '.platforms | join(",")' <<<"$spec")"
    --provenance=false
    --label "org.opencontainers.image.title=$image"
    --label "org.opencontainers.image.description=$(field "$spec" description)"
    --label "org.opencontainers.image.source=https://github.com/argyle-labs/orca"
    --label "org.opencontainers.image.version=$version"
    --label "org.opencontainers.image.revision=$(git -C "$REPO_ROOT" rev-parse HEAD)"
    --label "org.opencontainers.image.licenses=$(sed -n 's/^license = "\(.*\)"$/\1/p' "$REPO_ROOT/Cargo.toml" | head -1)"
  )
  ref="localhost/$image:$version-$(date +%s)-$$"
  docker buildx build "${args[@]}" --load --tag "$ref" "$IMAGES_DIR/$name"
  echo "$ref" >"$OUT_DIR/$image.ref"
  log "built $ref"

  has_rootfs "$spec" || return 0
  rootfs="${image}_${version}_amd64.tar.zst"
  docker buildx build "${args[@]}" --output type=tar,dest=- "$IMAGES_DIR/$name" |
    zstd -q -f -T0 -12 -o "$OUT_DIR/$rootfs"
  (cd "$OUT_DIR" && sha256sum "$rootfs" >"$rootfs.sha256")
  log "built $OUT_DIR/$rootfs"
}

assert_no_identity() {
  local root="$1" found
  found="$(
    find "$root" \( -name machine_id -o -name pki -o -name .db_key -o -name 'orca.db*' -o -name authorized_keys \
      -o -name 'ssh_host_*' -o -path '*/.ssh/id_*' -o -path '*/.docker/config.json' \) -print
    find "$root" -path "$root/etc/machine-id" -size +0
    grep -rIlE -e '^-----BEGIN ([A-Z]+ )*PRIVATE KEY-----' "$root" || true
  )"
  [ -z "$found" ] || die "identity files in the image:"$'\n'"$found"
  if [ -f "$root/etc/shadow" ]; then
    awk -F: '$2 !~ /^[!*]/ { print $1; bad = 1 } END { exit bad }' "$root/etc/shadow" || die "an account has a password"
  fi
}

check() {
  local spec image ref container rootfs key
  spec="$(manifest "$1")"
  image="$(field "$spec" image)"
  [ -f "$OUT_DIR/$image.ref" ] || die "$1 is not built; run scripts/images.sh build $1"
  ref="$(<"$OUT_DIR/$image.ref")"

  for key in title description source version revision licenses; do
    [ -n "$(label "$ref" "$key")" ] || die "$image has no $key label"
  done

  make_workdir
  mkdir "$work/oci"
  container="$(docker create "$ref")"
  docker export "$container" | tar -x --no-same-owner -C "$work/oci"
  docker rm -v "$container" >/dev/null
  assert_no_identity "$work/oci"

  if has_rootfs "$spec"; then
    rootfs="${image}_$(label "$ref" version)_amd64.tar.zst"
    (cd "$OUT_DIR" && sha256sum -c --quiet "$rootfs.sha256")
    mkdir "$work/rootfs"
    zstd -qdc "$OUT_DIR/$rootfs" | tar -x --no-same-owner -C "$work/rootfs"
    assert_no_identity "$work/rootfs"
    [ -L "$work/rootfs/sbin/init" ] || [ -x "$work/rootfs/sbin/init" ] || die "$rootfs has no /sbin/init"
  fi
  log "$image carries labels and no identity"

  "$IMAGES_DIR/$1/check.sh" "$ref"
}

command="${1:-}"
[ "$#" -eq 0 ] || shift
case "$command" in
  list) [ "$#" -eq 0 ] || usage; list ;;
  build) [ "$#" -ge 1 ] || usage; build "$@" ;;
  check) [ "$#" -eq 1 ] || usage; check "$1" ;;
  *) usage ;;
esac
