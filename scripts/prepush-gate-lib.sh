#!/usr/bin/env bash

gate_repo_root() {
  dirname "$(git rev-parse --path-format=absolute --git-common-dir)"
}

gate_root() {
  printf '%s/target\n' "$(gate_repo_root)"
}

gate_dir_for() {
  printf '%s/prepush-gate-%s\n' "$(gate_root)" "$(basename "$1")"
}

gate_claim() {
  mkdir -p "$1"
  printf '%s\n' "$2" >"$1/.worktree"
}

gate_orphans() {
  local dir owner
  for dir in "$(gate_root)"/prepush-gate-* "$(gate_root)/prepush-src"; do
    [ -d "$dir" ] || continue
    owner="$(cat "$dir/.worktree" 2>/dev/null || true)"
    if [ -z "$owner" ] || [ ! -d "$owner" ]; then
      printf '%s\n' "$dir"
    fi
  done
}

gate_prune_orphans() {
  local dir
  while IFS= read -r dir; do
    [ -n "$dir" ] && rm -rf "$dir"
  done < <(gate_orphans)
}

gate_mtime() {
  stat -c %Y "$1" 2>/dev/null || stat -f %m "$1"
}

gate_enforce_cap() {
  local keep="$1" limit_kb total dir kb
  limit_kb=$((${ORCA_PREPUSH_GATE_MAX_GB:-40} * 1024 * 1024))
  local -a dirs=()
  for dir in "$(gate_root)"/prepush-gate-*; do
    [ -d "$dir" ] && dirs+=("$dir")
  done
  [ "${#dirs[@]}" -gt 0 ] || return 0
  total="$(du -sk "${dirs[@]}" | awk '{ s += $1 } END { print s + 0 }')"
  while IFS=' ' read -r _ dir; do
    [ "$total" -gt "$limit_kb" ] || break
    [ "$dir" = "$keep" ] && continue
    kb="$(du -sk "$dir" | awk '{ print $1 }')"
    rm -rf "$dir"
    total=$((total - kb))
  done < <(for dir in "${dirs[@]}"; do
    printf '%s %s\n' "$(gate_mtime "$dir/.worktree" 2>/dev/null || gate_mtime "$dir")" "$dir"
  done | sort -n)
}
