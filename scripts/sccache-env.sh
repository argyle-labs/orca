#!/usr/bin/env bash
if [ -z "${RUSTC_WRAPPER:-}" ] && command -v sccache >/dev/null 2>&1; then
  export RUSTC_WRAPPER=sccache
  export SCCACHE_DIR="${SCCACHE_DIR:-$HOME/.cache/sccache}"
  export SCCACHE_BASEDIRS="${SCCACHE_BASEDIRS:-$(git rev-parse --show-toplevel)}"
fi
