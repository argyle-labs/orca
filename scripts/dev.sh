#!/usr/bin/env bash

set -uo pipefail
set -m

SERVE_BINARY=0
for arg in "$@"; do
  case "$arg" in
    --serve-binary) SERVE_BINARY=1 ;;
    *) echo "unknown flag: $arg"; exit 1 ;;
  esac
done

ORCA="$HOME/.local/bin/orca"
_CLEANUP_DONE=0
_DAEMON_WAS_LOADED=0
_SERVER_PID=
_BINARY_WATCH_PID=
_BINARY_SERVE_PID=

OS_KIND=""
case "$(uname -s)" in
  Darwin)  OS_KIND="macos" ;;
  Linux)   OS_KIND="linux" ;;
  *)       OS_KIND="other" ;;
esac

stop_system_daemon() {
  case "$OS_KIND" in
    macos)
      local plist="$HOME/Library/LaunchAgents/com.orca.daemon.plist"
      if [[ -f "$plist" ]] && launchctl list 2>/dev/null | grep -q "com.orca.daemon"; then
        echo "  stopping launchd daemon (com.orca.daemon)..."
        launchctl unload "$plist" 2>/dev/null || true
        _DAEMON_WAS_LOADED=1
      fi
      ;;
    linux)
      if systemctl --user is-enabled orca-daemon.service >/dev/null 2>&1; then
        echo "  stopping systemd --user daemon (orca-daemon.service)..."
        systemctl --user stop orca-daemon.service 2>/dev/null || true
        _DAEMON_WAS_LOADED=1
      fi
      ;;
  esac
}

start_system_daemon() {
  [[ $_DAEMON_WAS_LOADED -eq 1 ]] || return 0
  case "$OS_KIND" in
    macos)
      local plist="$HOME/Library/LaunchAgents/com.orca.daemon.plist"
      if [[ -f "$plist" ]]; then launchctl load "$plist" 2>/dev/null || true; fi
      ;;
    linux)
      systemctl --user start orca-daemon.service 2>/dev/null || true
      ;;
  esac
}

cleanup() {
  [[ $_CLEANUP_DONE -eq 1 ]] && return
  _CLEANUP_DONE=1
  echo ""
  echo "  stopping dev session..."
  trap '' TERM INT
  local jobs
  jobs=$(jobs -p)
  for jspec in %1 %2 %3 %4 %5 %6; do
    kill -TERM "$jspec" 2>/dev/null || true
  done
  for pid in $jobs; do
    kill -TERM "$pid"        2>/dev/null || true
    kill -TERM -- "-$pid"    2>/dev/null || true
  done
  sleep 0.4
  for jspec in %1 %2 %3 %4 %5 %6; do
    kill -KILL "$jspec" 2>/dev/null || true
  done
  for pid in $jobs; do
    kill -KILL "$pid"        2>/dev/null || true
    kill -KILL -- "-$pid"    2>/dev/null || true
  done
  ( start_system_daemon ) &
  disown 2>/dev/null || true
}
trap 'cleanup; exit 0' INT TERM

echo "  syncing specs..."
"$ORCA" spec sync --all 2>&1 | sed 's/^/[specs]    /' || true

ORCA_HTTP_PORT="${ORCA_HTTP_PORT:-12000}"
ORCA_HTTPS_PORT="${ORCA_HTTPS_PORT:-12443}"
VITE_PORT="${VITE_PORT:-12004}"
ORCA_MESH_PORT="${ORCA_MESH_PORT:-12002}"

stop_system_daemon
rm -f "$HOME/.orca/state.json"
for port in "$ORCA_HTTP_PORT" "$ORCA_HTTPS_PORT" "$VITE_PORT"; do
  if [[ "$port" == "$ORCA_MESH_PORT" ]]; then
    echo "  refusing to clear :$port (mesh port)"
    continue
  fi
  while IFS= read -r pid; do
    echo "  clearing :$port (pid $pid)"
    kill "$pid" 2>/dev/null || true
  done < <(lsof -ti tcp:"$port" -sTCP:LISTEN 2>/dev/null)
done
sleep 0.3

export ORCA_DEV_PARENT_PID=$$
export ORCA_HTTP_PORT ORCA_HTTPS_PORT

echo ""
echo "  orca  →  http://localhost:${ORCA_HTTP_PORT}  +  https://localhost:${ORCA_HTTPS_PORT}  (rust + vite HMR via :${VITE_PORT})"
echo ""

cd "$(git rev-parse --show-toplevel)" || exit 1
. scripts/sccache-env.sh
DEV_LINUX_TARGET=x86_64-unknown-linux-gnu
CARGO_TARGET="$(scripts/target-dir.sh)" || exit 1
DEV_BINARY=${CARGO_TARGET}/${DEV_LINUX_TARGET}/release/orca
export ORCA_LOG=${ORCA_LOG:-info,orca=debug,hyper=warn,mio=warn,h2=warn,reqwest=warn,rustls=warn,tower_http=warn,tungstenite=warn,mdns_sd=warn,mdns=warn}
DEV_SERVER_CMD='while true; do "'"$CARGO_TARGET"'"/debug/orca serve --dev; echo "  [server exited — respawning in 1s]"; sleep 1; done'

if [[ $SERVE_BINARY -eq 1 ]]; then
  DEV_LINUX_BUILD_CMD="cargo build --release --target ${DEV_LINUX_TARGET} -p orca-server 2>&1 | sed 's/^/[linux]    /' &"
  cargo watch \
    -w projects -w Cargo.toml -w Cargo.lock \
    --ignore 'target/**' --ignore '**/*.md' \
    -x 'build -p orca-server' \
    -s "$DEV_LINUX_BUILD_CMD" \
    -s "$DEV_SERVER_CMD" 2>&1 | sed 's/^/[server]   /' &
else
  cargo watch \
    -w projects -w Cargo.toml -w Cargo.lock \
    --ignore 'target/**' --ignore '**/*.md' \
    -x 'build -p orca-server' \
    -s "$DEV_SERVER_CMD" 2>&1 | sed 's/^/[server]   /' &
fi
_SERVER_PID=$!


if [[ $SERVE_BINARY -eq 1 ]]; then
  echo "  binary   →  http://0.0.0.0:12009  (linux x86_64 fleet hot-reload)"
  echo "              peers with dev source http://<hotel-ip>:12009 pull each new build"
  echo ""
  (while true; do
     until [[ -f "$CARGO_TARGET/debug/orca" ]]; do sleep 1; done
     "$CARGO_TARGET/debug/orca" dev-serve --binary "$DEV_BINARY" --port 12009 2>&1 | sed 's/^/[serve]    /'
     echo "  [serve exited — retrying in 3s]"
     sleep 3
   done) &
  _BINARY_SERVE_PID=$!
fi

wait
