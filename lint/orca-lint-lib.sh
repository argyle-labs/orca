#!/usr/bin/env bash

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

shell_shebang() {
  local line=$1 interpreter i=1 words=()
  case "$line" in '#!'*) ;; *) return 1 ;; esac
  read -r -a words <<<"${line#??}"
  [ "${#words[@]}" -gt 0 ] || return 1
  interpreter=${words[0]##*/}
  if [ "$interpreter" = env ]; then
    while [ "$i" -lt "${#words[@]}" ]; do
      case "${words[$i]}" in
        -u | -C | -P) i=$((i + 2)) ;;
        -* | *=*) i=$((i + 1)) ;;
        *) break ;;
      esac
    done
    [ "$i" -lt "${#words[@]}" ] || return 1
    interpreter=${words[$i]##*/}
  fi
  case "$interpreter" in sh | bash | dash | ksh) return 0 ;; esac
  return 1
}

shell_scripts() {
  local path first
  tracked_files '*.sh' '*.bash'
  while IFS= read -r -d '' path; do
    case "$path" in *.sh | *.bash) continue ;; esac
    first=""
    IFS= read -r first <"$path" || true
    shell_shebang "$first" && printf '%s\0' "$path"
  done < <(git grep -lzI -E '^#!' -- .)
  return 0
}

no_directives() {
  if grep -nHE '#[[:space:]]*shellcheck[[:space:]].*disable=' -- "$@"; then
    echo "orca-lint: remove the shellcheck directives above" >&2
    return 1
  fi
}
