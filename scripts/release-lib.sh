#!/usr/bin/env bash

[ -n "${ORCA_RELEASE_LIB_SOURCED:-}" ] && return 0
ORCA_RELEASE_LIB_SOURCED=1

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SERVER_TOML="${REPO_ROOT}/projects/server/Cargo.toml"
WOL_TOML="${REPO_ROOT}/projects/wol/Cargo.toml"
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

current_cargo_version() {
  grep '^version' "${REPO_ROOT}/Cargo.toml" | head -1 | sed 's/version = "\(.*\)"/\1/'
}

lock_sourced_entries() {
  awk '/^\[/{if(s)print n,v,s;n=v=s=""} /^name = /{n=$3} /^version = /{v=$3} /^source = /{s=$3} END{if(s)print n,v,s}' \
    "${REPO_ROOT}/Cargo.lock"
}

write_cargo_version() {
  local new="$1"
  local workspace_toml="${REPO_ROOT}/Cargo.toml"
  local old
  old="$(current_cargo_version)"
  if [ "$(uname -s)" = "Darwin" ]; then
    sed -i '' 's/^version = ".*"/version = "'"$new"'"/' "$workspace_toml"
  else
    sed -i 's/^version = ".*"/version = "'"$new"'"/' "$workspace_toml"
  fi
  local old_re
  old_re="$(printf '%s' "$old" | sed 's/[][\\.*^$/]/\\&/g')"
  local pin_expr='/path = "projects\//s/version = "='"$old_re"'"/version = "='"$new"'"/'
  if [ "$(uname -s)" = "Darwin" ]; then
    sed -i '' "$pin_expr" "$workspace_toml"
  else
    sed -i "$pin_expr" "$workspace_toml"
  fi
  log "workspace version → $new ($(grep '^version' "$workspace_toml" | head -1))"
  local readme="${REPO_ROOT}/README.md"
  if [ -f "$readme" ]; then
    local enc
    enc="v$(printf '%s' "$new" | sed 's/-/--/g')"
    if [ "$(uname -s)" = "Darwin" ]; then
      sed -i '' 's#badge/release-[^)]*-blue#badge/release-'"$enc"'-blue#' "$readme"
    else
      sed -i 's#badge/release-[^)]*-blue#badge/release-'"$enc"'-blue#' "$readme"
    fi
    log "README release badge → $enc"
  fi
  local lock_before lock_after
  lock_before="$(lock_sourced_entries)"
  ( cd "$REPO_ROOT" && cargo update --workspace ) \
    || die "cargo update --workspace failed — refusing to ship an out-of-sync Cargo.lock"
  lock_after="$(lock_sourced_entries)"
  if [ "$lock_before" != "$lock_after" ]; then
    echo "::error::cargo update --workspace changed non-member lock entries (stale/drifted Cargo.lock)" >&2
    diff <(printf '%s\n' "$lock_before") <(printf '%s\n' "$lock_after") >&2 || true
    die "Cargo.lock had drifted from Cargo.toml — commit a consistent lock before releasing"
  fi
  ( cd "$REPO_ROOT" && cargo metadata --locked --format-version=1 >/dev/null 2>&1 ) \
    || die "Cargo.lock is out of sync with Cargo.toml after bump — aborting release"
  export ORCA_RELEASE_VERSION="$new"
  log "exported ORCA_RELEASE_VERSION=$new for build.rs"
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
  version="$(current_cargo_version)"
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
    out="$("$runner" system build --execute \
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
