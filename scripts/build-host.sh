#!/usr/bin/env bash

set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/release-lib.sh"
cd "$REPO_ROOT"

HEADLESS=0
while [ $# -gt 0 ]; do
  case "$1" in
    --headless) HEADLESS=1; shift ;;
    *) die "unknown flag: $1" ;;
  esac
done

if [ "$HEADLESS" = "1" ]; then
  export RELEASE_NO_DEFAULT_FEATURES=1
  RELEASE_FEATURES=""
fi

target=$(host_target)
jobs=$(release_cargo_jobs 1)


cargo_build_target "$target" "$jobs"

cargo_target="$("$REPO_ROOT/scripts/target-dir.sh")" || die "could not resolve the cargo target dir"
bin="${cargo_target}/${target}/${RELEASE_PROFILE}/orca"
log "built → ${bin}"
