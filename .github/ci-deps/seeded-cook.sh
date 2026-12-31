#!/bin/sh
set -eu
target=${CARGO_TARGET_DIR:?}
toolchain=$(rustc -vV)
[ "$(cat "$target/.toolchain" 2>/dev/null)" = "$toolchain" ] || find "$target" -mindepth 1 -delete
cargo chef cook --recipe-path /recipe.json "$@"
crates=" $(sed -n 's/^name = "\(.*\)"$/\1/p' Cargo.lock | tr '\n-' ' _') "
find "$target" -mindepth 3 -maxdepth 4 \( -path '*/.fingerprint/*' -o -path '*/build/*' -o -path '*/deps/*' \) -prune -print |
  while IFS= read -r unit; do
    name=${unit##*/}
    name=${name%%.*}
    name=$(printf '%s' "${name%-*}" | tr - _)
    case "$crates" in
      *" $name "* | *" ${name#lib} "*) ;;
      *) rm -rf "$unit" ;;
    esac
  done
printf '%s\n' "$toolchain" > "$target/.toolchain"
