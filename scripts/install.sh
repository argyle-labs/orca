#!/usr/bin/env sh

set -eu

REPO="argyle-labs/orca"
VERSION="${ORCA_VERSION:-}"
TARGET="${ORCA_TARGET:-}"
INSTALL_DIR="${ORCA_INSTALL_DIR:-}"
PRERELEASE="${ORCA_PRERELEASE:-0}"
GITHUB_TOKEN="${GITHUB_TOKEN:-}"
FROM_FILE="${ORCA_FROM_FILE:-}"
SKIP_SHA="${ORCA_SKIP_SHA:-0}"
ADMIN_PUBKEY="${ORCA_ADMIN_PUBKEY:-}"
DEV_SETUP="${ORCA_DEV_SETUP:-0}"

while [ $# -gt 0 ]; do
  case "$1" in
    --version)         VERSION="$2"; shift 2 ;;
    --target)          TARGET="$2"; shift 2 ;;
    --dir)             INSTALL_DIR="$2"; shift 2 ;;
    --prerelease)      PRERELEASE=1; shift ;;
    --from-file)       FROM_FILE="$2"; shift 2 ;;
    --skip-sha)        SKIP_SHA=1; shift ;;
    --admin-pubkey)    ADMIN_PUBKEY="$2"; shift 2 ;;
    --dev-setup)       DEV_SETUP=1; shift ;;
    -h|--help)         sed -n '2,32p' "$0" 2>/dev/null || echo "see scripts/install.sh header"; exit 0 ;;
    *) echo "unknown flag: $1" >&2; exit 2 ;;
  esac
done

die() { echo "install.sh: $*" >&2; exit 1; }
warn() { echo "install.sh: warning: $*" >&2; }
need() { command -v "$1" >/dev/null 2>&1 || die "missing required tool: $1"; }

if [ "${ORCA_DEV_SETUP_ONLY:-0}" = "1" ]; then
  DEV_SETUP=1
fi

need chmod
need mv
need mkdir

HTTP_TOOL=""
if command -v curl >/dev/null 2>&1; then
  HTTP_TOOL=curl
elif command -v wget >/dev/null 2>&1; then
  HTTP_TOOL=wget
fi

http_get_json() {
  _url="$1"
  case "$HTTP_TOOL" in
    curl)
      curl -fsSL \
        -H "Authorization: Bearer ${GITHUB_TOKEN}" \
        -H "Accept: application/vnd.github+json" \
        -H "X-GitHub-Api-Version: 2022-11-28" \
        "$_url"
      ;;
    wget)
      wget -qO- \
        --header="Authorization: Bearer ${GITHUB_TOKEN}" \
        --header="Accept: application/vnd.github+json" \
        --header="X-GitHub-Api-Version: 2022-11-28" \
        "$_url"
      ;;
    *) die "need curl or wget to fetch from GitHub (use --from-file for push install)" ;;
  esac
}

http_get_asset() {
  _url="$1"; _out="$2"
  case "$HTTP_TOOL" in
    curl)
      curl -fsSL \
        -H "Authorization: Bearer ${GITHUB_TOKEN}" \
        -H "Accept: application/octet-stream" \
        -H "X-GitHub-Api-Version: 2022-11-28" \
        -o "$_out" "$_url"
      ;;
    wget)
      wget -qO "$_out" \
        --header="Authorization: Bearer ${GITHUB_TOKEN}" \
        --header="Accept: application/octet-stream" \
        --header="X-GitHub-Api-Version: 2022-11-28" \
        "$_url"
      ;;
    *) die "need curl or wget (use --from-file for push install)" ;;
  esac
}

ORCA_USER="orca"
ORCA_HOME_DIR="/var/lib/orca"
ORCA_SERVICE_BIN="${ORCA_HOME_DIR}/.local/bin/orca"

if [ "$(id -u)" != 0 ] \
   && [ "${ORCA_DEV_SETUP_ONLY:-0}" != "1" ] \
   && { [ -n "$ADMIN_PUBKEY" ] || [ -x "$ORCA_SERVICE_BIN" ]; }; then
  if command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
    warn "service install detected (daemon at $ORCA_SERVICE_BIN or --admin-pubkey set) — re-executing under sudo to target the service user"
    exec sudo env \
      ORCA_VERSION="$VERSION" \
      ORCA_TARGET="$TARGET" \
      ORCA_INSTALL_DIR="$INSTALL_DIR" \
      ORCA_PRERELEASE="$PRERELEASE" \
      GITHUB_TOKEN="$GITHUB_TOKEN" \
      ORCA_FROM_FILE="$FROM_FILE" \
      ORCA_SKIP_SHA="$SKIP_SHA" \
      ORCA_ADMIN_PUBKEY="$ADMIN_PUBKEY" \
      ORCA_DEV_SETUP="$DEV_SETUP" \
      sh "$0"
  else
    die "service daemon detected at $ORCA_SERVICE_BIN but not running as root and passwordless sudo is unavailable — re-run as root (ssh root@host) or grant sudo"
  fi
fi

if [ "$(id -u)" = 0 ]; then
  warn "running as root — installing for service user '$ORCA_USER'"
  INSTALL_DIR="${INSTALL_DIR:-$ORCA_HOME_DIR/.local/bin}"
  ORCA_HOME_TARGET="$ORCA_HOME_DIR/.orca"
  RUN_AS_ORCA=1
else
  INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/bin}"
  ORCA_HOME_TARGET="${ORCA_HOME:-$HOME/.orca}"
  RUN_AS_ORCA=0
fi

dev_setup() {
  _home="${1:-$HOME}"
  _cargo="${_home}/.cargo/bin/cargo"

  echo "→ dev-setup: installing build dependencies"
  if [ -f /etc/alpine-release ]; then
    apk add --no-cache build-base curl openssl-dev pkgconf 2>/dev/null \
      || warn "apk add failed — build tools may be incomplete"
  elif [ -f /etc/debian_version ]; then
    apt-get install -y build-essential curl pkg-config libssl-dev 2>/dev/null \
      || warn "apt-get failed — build tools may be incomplete"
  elif [ -f /etc/os-release ] && grep -qi 'unraid\|slackware' /etc/os-release 2>/dev/null; then
    warn "Unraid/Slackware detected — skipping automatic build-tools install; ensure gcc is available"
  else
    warn "unknown distro — skipping build-tools install; ensure gcc and libssl-dev are available"
  fi

  if [ -x "$_cargo" ]; then
    echo "→ dev-setup: rustup already installed at ${_home}/.cargo"
  else
    echo "→ dev-setup: installing rustup"
    if command -v curl >/dev/null 2>&1; then
      curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
        | sh -s -- -y --no-modify-path --default-toolchain stable
    elif command -v wget >/dev/null 2>&1; then
      wget -qO- https://sh.rustup.rs \
        | sh -s -- -y --no-modify-path --default-toolchain stable
    else
      warn "neither curl nor wget found — cannot install rustup"
      return 1
    fi
  fi

  if [ -x "${_home}/.cargo/bin/cargo-watch" ]; then
    echo "✓ dev-setup: cargo-watch already installed"
  else
    echo "→ dev-setup: installing cargo-watch"
    if "${_home}/.cargo/bin/cargo" install cargo-watch; then
      echo "✓ dev-setup: cargo-watch installed"
    else
      warn "cargo-watch install failed"
    fi
  fi
}

if [ "${ORCA_DEV_SETUP_ONLY:-0}" = "1" ]; then
  dev_setup "$HOME"
  exit $?
fi

has_openssl3() {
  _lc_arch="$(uname -m)"
  _lc_tag=x86-64
  [ "$_lc_arch" = x86_64 ] || _lc_tag="$_lc_arch"
  for _lc_lib in libssl.so.3 libcrypto.so.3; do
    has_lib "$_lc_lib" "$_lc_tag" "$_lc_arch" || return 1
  done
  return 0
}

has_lib() {
  if command -v ldconfig >/dev/null 2>&1 \
     && ldconfig -p 2>/dev/null | grep -F "$1 " | grep -qF "$2"; then
    return 0
  fi
  for _lc_dir in /lib64 /usr/lib64 "/lib/${3}-linux-gnu" "/usr/lib/${3}-linux-gnu"; do
    [ -e "${_lc_dir}/$1" ] && return 0
  done
  return 1
}

detect_target() {
  os="$(uname -s)"
  arch="$(uname -m)"

  case "$arch" in
    arm64|aarch64) arch=aarch64 ;;
    x86_64|amd64)  arch=x86_64  ;;
    *) die "unsupported CPU architecture: $arch" ;;
  esac

  case "$os" in
    Darwin)
      echo "${arch}-apple-darwin"
      ;;
    Linux)
      libc=gnu
      if [ -f /etc/alpine-release ]; then
        libc=musl
      elif command -v ldd >/dev/null 2>&1 && ldd --version 2>&1 | grep -qi musl; then
        libc=musl
      elif command -v getconf >/dev/null 2>&1 \
           && ! getconf GNU_LIBC_VERSION >/dev/null 2>&1 \
           && ! ldd --version 2>&1 | grep -qi 'glibc\|gnu'; then
        libc=musl
      elif ! has_openssl3; then
        libc=musl
      fi
      [ "$arch" = x86_64 ] || die "no release binary for ${arch} Linux; Linux releases are x86_64 only"
      echo "${arch}-unknown-linux-${libc}"
      ;;
    *) die "unsupported OS: $os (try --target)" ;;
  esac
}

if [ -z "$TARGET" ]; then
  TARGET="$(detect_target)"
fi

CHANNEL=stable
[ "$PRERELEASE" = "1" ] && CHANNEL=beta
VERSION_GIVEN="$VERSION"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

if [ -n "$FROM_FILE" ]; then
  [ -f "$FROM_FILE" ] || die "--from-file: not found: $FROM_FILE"
  cp "$FROM_FILE" "${TMP}/orca"
  if [ "$SKIP_SHA" != "1" ]; then
    [ -f "${FROM_FILE}.sha256" ] || die "expected ${FROM_FILE}.sha256 next to --from-file (or pass --skip-sha)"
    cp "${FROM_FILE}.sha256" "${TMP}/orca.sha256"
  fi
  VERSION="${VERSION:-unknown}"
  echo "→ installing orca ${VERSION} (${TARGET}, from-file) to ${INSTALL_DIR}"
else
  [ -n "$GITHUB_TOKEN" ] || die "GITHUB_TOKEN is required for download mode (export GITHUB_TOKEN, or use --from-file)"
  [ -n "$HTTP_TOOL" ] || die "no http tool found (need curl or wget) — install one, or use --from-file"

  if [ -z "$VERSION" ]; then
    if [ "$CHANNEL" = "beta" ]; then
      VERSION="$(http_get_json "https://api.github.com/repos/${REPO}/releases?per_page=30" \
        | grep '"tag_name":' \
        | sed -E 's/.*"tag_name": *"([^"]+)".*/\1/' \
        | head -n1)"
      [ -n "$VERSION" ] || die "no prerelease found for ${REPO}"
    else
      VERSION="$(http_get_json "https://api.github.com/repos/${REPO}/releases/latest" \
        | grep '"tag_name":' \
        | sed -E 's/.*"tag_name": *"([^"]+)".*/\1/')"
      [ -n "$VERSION" ] || die "could not resolve latest stable (try --version or --prerelease)"
    fi
  fi

  _asset_ver="${VERSION#v}"

  echo "→ installing orca ${VERSION} (${TARGET}) to ${INSTALL_DIR}"

  RELEASE_JSON="$(http_get_json "https://api.github.com/repos/${REPO}/releases/tags/${VERSION}")"
  if [ -n "$VERSION_GIVEN" ]; then
    if printf '%s' "$RELEASE_JSON" | grep -Eq '"prerelease": *true'; then
      CHANNEL=beta
    elif [ "$PRERELEASE" != "1" ]; then
      CHANNEL=stable
    fi
  fi
  asset_url() {
    echo "$RELEASE_JSON" \
      | awk -v target="$1" '
          /"url":/ { last_url = $0 }
          $0 ~ "\"name\": *\"" target "\"" {
            sub(/^[^"]*"url"[[:space:]]*:[[:space:]]*"/, "", last_url)
            sub(/".*/, "", last_url)
            print last_url
            exit
          }
        '
  }
  ASSET="orca-${_asset_ver}-${TARGET}"
  URL_BIN="$(asset_url "${ASSET}")"
  if [ -z "$URL_BIN" ]; then
    ASSET="orca-${TARGET}"
    URL_BIN="$(asset_url "${ASSET}")"
  fi
  [ -n "$URL_BIN" ] || die "neither 'orca-${_asset_ver}-${TARGET}' nor 'orca-${TARGET}' found in release ${VERSION}"
  ASSET_SUM="${ASSET}.sha256"
  URL_SUM="$(asset_url "${ASSET_SUM}")"
  [ -n "$URL_SUM" ] || die "asset '${ASSET_SUM}' not found in release ${VERSION}"

  http_get_asset "$URL_BIN" "${TMP}/orca" \
    || die "download failed: $URL_BIN"
  http_get_asset "$URL_SUM" "${TMP}/orca.sha256" \
    || die "checksum download failed: $URL_SUM"
fi

if [ "$SKIP_SHA" != "1" ]; then
  EXPECTED="$(awk '{print $1}' "${TMP}/orca.sha256")"
  if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL="$(sha256sum "${TMP}/orca" | awk '{print $1}')"
  elif command -v shasum >/dev/null 2>&1; then
    ACTUAL="$(shasum -a 256 "${TMP}/orca" | awk '{print $1}')"
  else
    die "no sha256 tool available (need sha256sum or shasum)"
  fi
  [ "$EXPECTED" = "$ACTUAL" ] || die "checksum mismatch: expected $EXPECTED got $ACTUAL"
fi

mkdir -p "$INSTALL_DIR"
chmod +x "${TMP}/orca"
mv "${TMP}/orca" "${INSTALL_DIR}/orca"

if [ "$(uname -s)" = "Darwin" ]; then
  xattr -d com.apple.quarantine "${INSTALL_DIR}/orca" 2>/dev/null || true
  codesign --verify --strict "${INSTALL_DIR}/orca" 2>/dev/null \
    || codesign --force --sign - --identifier wtf.argyle.orca --timestamp=none "${INSTALL_DIR}/orca" 2>/dev/null \
    || true
fi

restart_orca_service() {
  case "$(uname -s)" in
    Darwin)
      if launchctl list 2>/dev/null | grep -q com.orca.daemon; then
        launchctl kickstart -k "gui/$(id -u)/com.orca.daemon" 2>/dev/null \
          && echo "✓ daemon restarted (launchd)"
      fi
      ;;
    Linux)
      if command -v systemctl >/dev/null 2>&1 \
         && systemctl --user is-enabled orca-daemon.service >/dev/null 2>&1; then
        systemctl --user restart orca-daemon.service 2>/dev/null \
          && echo "✓ daemon restarted (systemd --user)"
      elif command -v systemctl >/dev/null 2>&1 \
         && grep -qs 'daemon --port' "$HOME/.config/systemd/user/orca.service"; then
        systemctl --user restart orca.service 2>/dev/null \
          && echo "✓ daemon restarted (systemd --user, legacy unit)"
      fi
      ;;
  esac
}
restart_orca_service

orca_system_install() {
  "${INSTALL_DIR}/orca" system install --execute "$@" && return 0
  "${INSTALL_DIR}/orca" system install --help 2>/dev/null | grep -q -- '--execute' && return 1
  "${INSTALL_DIR}/orca" system install "$@"
}

mkdir -p "$ORCA_HOME_TARGET"
printf '%s\n' "$CHANNEL" > "${ORCA_HOME_TARGET}/channel"

if [ "$RUN_AS_ORCA" = "1" ]; then
  echo "✓ installed: ${INSTALL_DIR}/orca  (channel: ${CHANNEL}, user: ${ORCA_USER})"
  echo "→ bootstrapping daemon as ${ORCA_USER} via system service"
  if [ -n "$ADMIN_PUBKEY" ]; then
    orca_system_install --service-user "$ORCA_USER" --admin-pubkey "$ADMIN_PUBKEY" \
      || warn "daemon install failed — re-run: ${INSTALL_DIR}/orca system install --execute --service-user $ORCA_USER"
  else
    orca_system_install --service-user "$ORCA_USER" \
      || warn "daemon install failed — re-run: ${INSTALL_DIR}/orca system install --execute --service-user $ORCA_USER"
  fi
  chown -R "$ORCA_USER" "$ORCA_HOME_DIR/.local" "$ORCA_HOME_TARGET" 2>/dev/null \
    || warn "chown to ${ORCA_USER} failed — check service user/group exist"
  if [ -d /usr/local/bin ] && [ ! -e /usr/local/bin/orca ]; then
    ln -sf "${INSTALL_DIR}/orca" /usr/local/bin/orca \
      && echo "✓ symlinked /usr/local/bin/orca → ${INSTALL_DIR}/orca"
  fi
  if command -v systemctl >/dev/null 2>&1 && systemctl is-enabled orca-daemon.service >/dev/null 2>&1; then
    systemctl restart orca-daemon.service 2>/dev/null && echo "✓ daemon restarted (systemd)"
  elif command -v systemctl >/dev/null 2>&1 && grep -qs 'daemon --port' /etc/systemd/system/orca.service; then
    systemctl restart orca.service 2>/dev/null && echo "✓ daemon restarted (systemd, legacy unit)"
  elif command -v rc-service >/dev/null 2>&1 && rc-service -e orca >/dev/null 2>&1; then
    rc-service orca restart 2>/dev/null && echo "✓ daemon restarted (openrc)"
  elif [ -x /etc/rc.d/rc.orca ]; then
    /etc/rc.d/rc.orca restart >/dev/null 2>&1 && echo "✓ daemon restarted (unraid)"
  fi
  if [ "$DEV_SETUP" = "1" ]; then
    ORCA_DEV_SETUP_ONLY=1 su -s /bin/sh "$ORCA_USER" -c "sh '$0'" \
      || warn "dev-setup failed — re-run: ORCA_DEV_SETUP_ONLY=1 su -s /bin/sh $ORCA_USER -c 'sh install.sh'"
  fi
  exit 0
fi

echo "✓ installed: ${INSTALL_DIR}/orca  (channel: ${CHANNEL})"
case ":$PATH:" in
  *":${INSTALL_DIR}:"*) ;;
  *) echo "  note: ${INSTALL_DIR} is not in your PATH" ;;
esac

if [ "$DEV_SETUP" = "1" ]; then
  dev_setup "$HOME"
fi

"${INSTALL_DIR}/orca" --version 2>/dev/null || true
