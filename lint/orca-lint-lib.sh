#!/usr/bin/env bash

ORCA_LINT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

tracked_files() {
  local entry meta path
  while IFS= read -r -d '' entry; do
    meta=${entry%%$'\t'*}
    path=${entry#*$'\t'}
    case "$meta" in 160000\ * | *\ [123]) continue ;; esac
    [ -e "$path" ] && printf '%s\0' "$path"
  done < <(git ls-files -s -z -- "$@")
  return 0
}

shell_scripts() {
  tracked_files '*.sh' '*.bash'
  git grep -lzI -E '^#!' -- . ':!*.sh' ':!*.bash' |
    xargs -0 -r node --experimental-strip-types --no-warnings "$ORCA_LINT_DIR/shell-shebang.ts"
}

no_directives() {
  if grep -nHE '#[[:space:]]*shellcheck[[:space:]].*disable=' -- "$@"; then
    echo "orca-lint: remove the shellcheck directives above" >&2
    return 1
  fi
}
