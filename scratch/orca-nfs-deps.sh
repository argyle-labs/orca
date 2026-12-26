#!/bin/sh
set -u

REQUIRED="${REQUIRED:-/mnt/pool/data /mnt/pool/downloads}"
MAX_WAIT="${MAX_WAIT:-90}"

log() { logger -t orca-nfs-deps -- "$*" 2>/dev/null; echo "[orca-nfs-deps] $*"; }

probe() {
  if command -v mountpoint >/dev/null 2>&1; then
    mountpoint -q "$1" || return 1
  else
    grep -q " $1 " /proc/mounts || return 1
  fi
  timeout 5 stat -- "$1" >/dev/null 2>&1
}

remediate() {
  if command -v systemctl >/dev/null 2>&1; then
    unit=$(systemd-escape -p --suffix=automount "$1" 2>/dev/null)
    [ -n "$unit" ] && systemctl reset-failed "$unit" "${unit%.automount}.mount" 2>/dev/null
  fi
  mount "$1" 2>/dev/null
}

waited=0
for m in $REQUIRED; do
  while ! probe "$m"; do
    remediate "$m"
    probe "$m" && break
    if [ "$waited" -ge "$MAX_WAIT" ]; then
      log "TIMEOUT waiting for $m after ${MAX_WAIT}s; aborting (will retry next run)"
      exit 1
    fi
    sleep 2
    waited=$((waited + 2))
  done
done
log "all NFS mounts live (waited ${waited}s)"

command -v docker >/dev/null 2>&1 || exit 0
if command -v rc-service >/dev/null 2>&1; then
  rc-service docker status 2>/dev/null | grep -q started || {
    log "docker not started yet; nothing to do"
    exit 0
  }
fi

restarted=0
for c in $(docker ps -a --format '{{.Names}}' 2>/dev/null); do
  binds=$(docker inspect -f '{{range .Mounts}}{{.Source}} {{end}}' "$c" 2>/dev/null || true)
  case " $binds " in
    *" /mnt/pool/"*)
      state=$(docker inspect -f '{{.State.Status}}' "$c" 2>/dev/null || echo unknown)
      if [ "$state" != "running" ]; then
        log "restarting NFS-dependent container $c (was: $state)"
        if docker start "$c" >/dev/null 2>&1; then
          restarted=$((restarted + 1))
        else
          log "FAILED to start $c"
        fi
      fi
      ;;
  esac
done
log "done (restarted ${restarted} container(s))"
