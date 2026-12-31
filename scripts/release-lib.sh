#!/usr/bin/env bash

[ -n "${ORCA_RELEASE_LIB_SOURCED:-}" ] && return 0
ORCA_RELEASE_LIB_SOURCED=1

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SERVER_TOML="${REPO_ROOT}/projects/server/Cargo.toml"
WOL_TOML="${REPO_ROOT}/projects/wol-helper/Cargo.toml"
DIST_DIR="${REPO_ROOT}/dist-release"

: "${RELEASE_FEATURES:=}"

: "${RELEASE_PROFILE:=release}"

host_target() {
  if command -v rustc >/dev/null 2>&1; then
    rustc -vV | awk '/^host:/ {print $2}'
    return
  fi
  local os arch
  case "$(uname -s)" in
    Darwin) os=apple-darwin ;;
    Linux)  os=unknown-linux-gnu ;;
    *) die "host_target: unsupported OS $(uname -s)" ;;
  esac
  case "$(uname -m)" in
    x86_64|amd64) arch=x86_64 ;;
    arm64|aarch64) arch=aarch64 ;;
    *) die "host_target: unsupported arch $(uname -m)" ;;
  esac
  echo "${arch}-${os}"
}

die() { echo "error: $*" >&2; exit 1; }
log() { echo "→ $*"; }

ORCA_CODESIGN_IDENTIFIER="wtf.argyle.orca"

secq() {
  case "$1" in
    *$'\n'*) echo "error: security -i value contains a newline" >&2; return 1 ;;
  esac
  local s=${1//\\/\\\\}
  s=${s//\"/\\\"}
  printf '"%s"' "$s"
}

codesign_identity_hash() {
  local listing
  listing=$(security find-identity -p codesigning "$2" 2>/dev/null) || true
  ID="\"$1\"" awk 'index($0, ENVIRON["ID"]) && $2 ~ /^[0-9A-F]{40}$/ && !h { h = $2 } END { if (h) print h }' <<<"$listing"
}

codesign_orca() {
  local identity="${ORCA_CODESIGN_IDENTITY:--}"
  local args=(--force --sign "$identity" --identifier "$ORCA_CODESIGN_IDENTIFIER" --timestamp=none)
  [ "$identity" = "-" ] || args+=(--options runtime)
  [ -z "${ORCA_CODESIGN_KEYCHAIN:-}" ] || args+=(--keychain "$ORCA_CODESIGN_KEYCHAIN")
  codesign "${args[@]}" "$1"
}

detect_cores() {
  if command -v nproc >/dev/null 2>&1; then
    nproc
  elif [ "$(uname -s)" = "Darwin" ]; then
    sysctl -n hw.ncpu
  else
    echo 4
  fi
}

release_cargo_jobs() {
  local parallel="$1" cores jobs
  if [ -n "${RELEASE_CARGO_JOBS:-}" ]; then
    echo "$RELEASE_CARGO_JOBS"
    return
  fi
  cores=$(detect_cores)
  jobs=$(( cores / parallel ))
  [ "$jobs" -lt 1 ] && jobs=1
  echo "$jobs"
}

release_version() {
  local version
  version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$REPO_ROOT/Cargo.toml" | head -1)"
  [ -n "$version" ] || die "no workspace version in Cargo.toml"
  echo "$version"
}

require_release_version() {
  local want="${1#v}" mode="${2:-}" have
  have="$(release_version)"
  [ "$have" = "$want" ] && return 0
  if [ "$have" = "0.0.0" ] && [ "$mode" = "rebuild" ]; then
    git ls-remote --exit-code --tags origin "refs/tags/$1" >/dev/null || die "rebuild of $1: no such tag"
    log "rebuilding $1, cut before workspace versions; the build writes $want"
    return 0
  fi
  die "workspace version $have != release $want; the merge to main sets the version"
}

require_plain_tag() {
  [[ "${1#v}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "release tag '$1' is not a plain X.Y.Z (release tags are plain vX.Y.Z)"
}

next_patch_version() {
  require_plain_tag "$1"
  local major minor patch
  IFS=. read -r major minor patch <<< "${1#v}"
  echo "${major}.${minor}.$((patch + 1))"
}

latest_release_tag() {
  git tag -l 'v[0-9]*' | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -1 || true
}

release_next_version() {
  local version latest
  version="$(release_version)"
  [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "workspace version $version is a prerelease; set a plain X.Y.Z"
  git fetch --tags --quiet
  latest="$(latest_release_tag)"
  if [ -z "$latest" ] || { [ "$version" != "${latest#v}" ] && version_at_least "$version" "${latest#v}"; }; then
    echo "$version"
    return 0
  fi
  version_at_least "$version" "${latest#v}" \
    || log "workspace version $version is behind the latest release $latest; raising it" >&2
  next_patch_version "$latest"
}

version_at_least() {
  [ "$(printf '%s\n%s\n' "$1" "$2" | sort -V | tail -1)" = "$1" ]
}

release_draft_tag() {
  local version latest
  version="$(release_version)"
  require_plain_tag "v$version"
  git fetch --tags --quiet
  if git rev-parse -q --verify "refs/tags/v$version" >/dev/null; then
    log "v$version is already released" >&2
    return 0
  fi
  latest="$(latest_release_tag)"
  [ -z "$latest" ] || version_at_least "$version" "${latest#v}" \
    || die "workspace version $version is behind the latest release $latest"
  echo "v$version"
}

cargo_build_target() {
  local target="$1"
  local jobs="$2"
  cd "$REPO_ROOT" || return

  local features_args=()
  [ -n "${RELEASE_NO_DEFAULT_FEATURES:-}" ] && features_args+=(--no-default-features)
  [ -n "$RELEASE_FEATURES" ] && features_args+=(--features "$RELEASE_FEATURES")

  log "building ${target} (profile=${RELEASE_PROFILE}, cargo -j${jobs}${RELEASE_NO_DEFAULT_FEATURES:+, no-default-features}${RELEASE_FEATURES:+, features=$RELEASE_FEATURES})"

  case "$target" in
    *-apple-darwin)
      MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --locked \
        --profile "$RELEASE_PROFILE" --jobs "$jobs" ${features_args[@]+"${features_args[@]}"} \
        --target "$target" --manifest-path "$SERVER_TOML"
      ;;
    *)
      env "CARGO_PROFILE_$(printf '%s' "$RELEASE_PROFILE" | tr '[:lower:]-' '[:upper:]_')_CODEGEN_UNITS=4" \
        cargo zigbuild --locked --profile "$RELEASE_PROFILE" --jobs "$jobs" ${features_args[@]+"${features_args[@]}"} \
        --target "$target" --manifest-path "$SERVER_TOML"
      case "$target" in
        *-linux-*)
          cargo zigbuild --locked --profile "$RELEASE_PROFILE" --jobs "$jobs" \
            --target "$target" --manifest-path "$WOL_TOML"
          ;;
      esac
      ;;
  esac
}

stage_target_asset() {
  local target="$1"
  local version
  version="$(release_version)"
  local asset="orca-${version}-${target}"
  cd "$REPO_ROOT" || return
  mkdir -p "$DIST_DIR"
  local cargo_target
  cargo_target="$("$REPO_ROOT/scripts/target-dir.sh")" || die "could not resolve the cargo target dir"
  cp "${cargo_target}/${target}/${RELEASE_PROFILE}/orca" "${DIST_DIR}/${asset}"
  case "$target" in
    *-apple-darwin)
      if [ "$(uname -s)" = "Darwin" ]; then
        codesign_orca "${DIST_DIR}/${asset}" 2>/dev/null \
          || log "warn: codesign failed for ${asset} — install.sh will retry on target"
      fi
      ;;
  esac
  ( cd "$DIST_DIR" && shasum -a 256 "$asset" > "${asset}.sha256" )

  local legacy="orca-${target}"
  cp "${DIST_DIR}/${asset}" "${DIST_DIR}/${legacy}"
  ( cd "$DIST_DIR" && shasum -a 256 "$legacy" > "${legacy}.sha256" )

  case "$target" in
    *-linux-*)
      local wol="orca-wol-${version}-${target}"
      cp "${cargo_target}/${target}/${RELEASE_PROFILE}/orca-wol" "${DIST_DIR}/${wol}"
      ( cd "$DIST_DIR" && shasum -a 256 "$wol" > "${wol}.sha256" )
      ;;
  esac
}

install_orca_binary() {
  local src="$1"
  local dest="$2"
  [ -n "$src" ]  || die "install_orca_binary: source path required"
  [ -n "$dest" ] || die "install_orca_binary: destination path required"
  [ -f "$src" ]  || die "install_orca_binary: source not found: $src"

  mkdir -p "$(dirname "$dest")"

  if [ -L "$dest" ]; then
    log "removing stale symlink at ${dest}"
    rm -f "$dest"
  fi

  if [ -f "$dest" ] && cmp -s "$src" "$dest"; then
    log "binary unchanged → ${dest}"
    return 0
  fi

  cp "$src" "$dest"
  chmod +x "$dest"

  if [ "$(uname -s)" = "Darwin" ]; then
    codesign --verify --strict "$dest" 2>/dev/null || codesign_orca "$dest" 2>/dev/null || true
  fi

  log "installed → ${dest}"
}

build_os_packages() {
  local host
  host="$(host_target)"
  local runner="${DIST_DIR}/orca-${host}"
  [ -x "$runner" ] || die "build_os_packages: host binary ${runner} missing — stage the host target first"

  local rows=(
    "deb      x86_64  x86_64-unknown-linux-gnu   dpkg-deb"
    "deb      aarch64 aarch64-unknown-linux-gnu  dpkg-deb"
    "rpm      x86_64  x86_64-unknown-linux-gnu   rpmbuild"
    "rpm      aarch64 aarch64-unknown-linux-gnu  rpmbuild"
    "apk      x86_64  x86_64-unknown-linux-musl  "
    "pkgbuild x86_64  x86_64-unknown-linux-gnu   "
    "homebrew x86_64  x86_64-unknown-linux-gnu   "
    "pkg      x86_64  x86_64-apple-darwin        pkgbuild"
    "pkg      aarch64 aarch64-apple-darwin       pkgbuild"
    "plg      x86_64  x86_64-unknown-linux-gnu   "
  )

  local row fmt arch triple tool bin out marker
  for row in "${rows[@]}"; do
    read -r fmt arch triple tool <<< "$row"
    bin="${DIST_DIR}/orca-${triple}"
    if [ ! -f "$bin" ]; then
      log "skip ${fmt}/${arch} — ${bin} not in build set"
      continue
    fi
    if [ -n "$tool" ] && ! command -v "$tool" >/dev/null 2>&1; then
      log "skip ${fmt}/${arch} — missing ${tool}"
      continue
    fi
    if [ "$fmt" = "rpm" ] && [ "$(uname -s)" != "Linux" ]; then
      log "skip ${fmt}/${arch} — rpmbuild cannot cross-build on $(uname -s); build on a Linux host"
      continue
    fi
    log "package ${fmt}/${arch} (binary: orca-${triple})"
    marker="$(mktemp)"
    out="$("$runner" system build \
      --format "$fmt" \
      --binary "$bin" \
      --arch "$arch" \
      --out-dir "$DIST_DIR" 2>&1)" \
      || { rm -f "$marker"; printf '%s\n' "$out" >&2; die "package ${fmt}/${arch} failed"; }
    printf '%s\n' "$out"
    if printf '%s' "$out" | grep -Eq '"dryRun": *true'; then
      rm -f "$marker"
      die "package ${fmt}/${arch}: system build only dry-ran"
    fi
    if [ -z "$(find "$DIST_DIR" -mindepth 1 -maxdepth 2 -newer "$marker" -print -quit)" ]; then
      rm -f "$marker"
      die "package ${fmt}/${arch}: no new file in ${DIST_DIR}"
    fi
    rm -f "$marker"
  done
}
