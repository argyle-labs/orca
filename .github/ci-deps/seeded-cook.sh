#!/bin/sh
set -eu
if [ -n "${UNITS:-}" ]; then
  exec cargo "$@" --message-format=json-render-diagnostics > "$UNITS"
fi
target=${CARGO_TARGET_DIR:?}
toolchain=$(
  rustc -vV
  cargo chef --version
  printf '%s\n' "${ORCA_DEPS_BASE:?}"
  env | sed -n -E '/^(RUSTFLAGS|RUSTC_WRAPPER|CARGO_[A-Z0-9_]*(RUSTFLAGS|LINKER))=/p' | sort
)
[ "$(cat "$target/.toolchain" 2>/dev/null)" = "$toolchain" ] || find "$target" -mindepth 1 -delete
UNITS=$(mktemp)
CARGO=$(command -v "$0") UNITS=$UNITS cargo-chef chef cook --recipe-path /recipe.json "$@"
prune-units "$target" "$UNITS"
printf '%s\n' "$toolchain" > "$target/.toolchain"
