#!/usr/bin/env bash
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

status=0

tracked_files() {
  git ls-files -z | grep -zv '^scripts/check-no-real-ips.sh$'
}

patterns=()

if [ -n "${ORCA_FORBIDDEN_IP_PATTERNS:-}" ]; then
  while IFS= read -r line; do
    line="${line#"${line%%[![:space:]]*}"}"
    line="${line%"${line##*[![:space:]]}"}"
    [ -z "$line" ] && continue
    case "$line" in \#*) continue ;; esac
    patterns+=("$line")
  done < <(printf '%s\n' "$ORCA_FORBIDDEN_IP_PATTERNS" | tr ',' '\n')
fi

LOCAL_PATTERNS="hooks/forbidden-ip-patterns.local"
if [ -f "$LOCAL_PATTERNS" ]; then
  while IFS= read -r line; do
    [ -z "$line" ] && continue
    case "$line" in \#*) continue ;; esac
    patterns+=("$line")
  done <"$LOCAL_PATTERNS"
fi

if [ ${#patterns[@]} -eq 0 ]; then
  echo "check-no-real-ips: no forbidden patterns configured — layer 1 skipped." >&2
  echo "  Set ORCA_FORBIDDEN_IP_PATTERNS or create $LOCAL_PATTERNS to enable it." >&2
else
  for p in "${patterns[@]}"; do
    if hits="$(tracked_files | xargs -0 grep -nHE -- "$p" 2>/dev/null)"; then
      echo "ERROR: forbidden real-fleet pattern found (matched a configured pattern):" >&2
      echo "$hits" >&2
      status=1
    fi
  done
fi

allow_res=(
  '^10\.0\.[0-9]{1,3}\.[0-9]{1,3}$'
  '^100\.64\.0\.[0-9]{1,3}$'
  '^127\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}$'
  '^172\.17\.[0-9]{1,3}\.[0-9]{1,3}$'
  '^192\.0\.2\.[0-9]{1,3}$'
  '^198\.51\.100\.[0-9]{1,3}$'
  '^203\.0\.113\.[0-9]{1,3}$'
  '^0\.0\.0\.0$'
  '^255\.255\.255\.255$'
  '^224\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}$'
)

is_allowed() {
  local ip=$1
  local re
  for re in "${allow_res[@]}"; do
    [[ $ip =~ $re ]] && return 0
  done
  return 1
}

oct='[0-9]{1,3}'
private_v4="(10\.$oct\.$oct\.$oct"
private_v4+="|169\.254\.$oct\.$oct"
private_v4+="|172\.(1[6-9]|2[0-9]|3[01])\.$oct\.$oct"
private_v4+="|192\.168\.$oct\.$oct"
private_v4+="|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.$oct\.$oct)"

offenders=""
while IFS= read -r hit; do
  [ -z "$hit" ] && continue
  ip="${hit##*:}"
  is_allowed "$ip" || offenders+="$hit"$'\n'
done < <(tracked_files | xargs -0 grep -oHE "$private_v4" 2>/dev/null | sort -u)

if [ -n "$offenders" ]; then
  echo "ERROR: private address in the tracked tree that is not a known placeholder:" >&2
  printf '%s' "$offenders" >&2
  echo >&2
  echo "If it is a placeholder, use the 10.0.0.0/16 doc range." >&2
  echo "If it is real, remove it — this repo mirrors to a PUBLIC GitHub." >&2
  status=1
fi

v6_offenders=""
while IFS= read -r hit; do
  [ -z "$hit" ] && continue
  lit="fd${hit##*:fd}"
  case "$lit" in
    fd00:*) continue ;;
  esac
  v6_offenders+="$hit"$'\n'
done < <(tracked_files | xargs -0 grep -oHEi -- 'fd[0-9a-f]{2}:[0-9a-f:]*' 2>/dev/null | sort -u)

if [ -n "$v6_offenders" ]; then
  echo "ERROR: non-doc IPv6 ULA literal found (use the fd00: doc prefix):" >&2
  printf '%s' "$v6_offenders" >&2
  status=1
fi

[ "$status" -ne 0 ] && exit 1

echo "check-no-real-ips: clean (no unallowlisted private address in the tracked tree)"
