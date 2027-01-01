#!/usr/bin/env bash

gate_cargo() {
  if command -v cargo-slot >/dev/null 2>&1; then
    cargo-slot "$@"
  else
    cargo "$@"
  fi
}

gate_repo_root() {
  dirname "$(git rev-parse --path-format=absolute --git-common-dir)"
}

gate_root() {
  printf '%s/target\n' "$(gate_repo_root)"
}

gate_dir_for() {
  printf '%s/prepush-gate-%s-%s\n' "$(gate_root)" "$(basename "$1")" "$(printf '%s' "$1" | cksum | cut -d' ' -f1)"
}

gate_src_for() {
  printf '%s/src\n' "$(gate_dir_for "$1")"
}

gate_claim() {
  mkdir -p "$1"
  printf '%s\n' "$2" >"$1/.worktree"
  printf '%s\n' "$$" >"$1/.lock"
}

gate_release() {
  rm -f "$1/.lock"
}

gate_in_use() {
  local pid
  pid="$(cat "$1/.lock" 2>/dev/null || true)"
  [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null
}

gate_worktrees() {
  git worktree list --porcelain | sed -n 's/^worktree //p'
}

gate_orphans() {
  local dir owner worktrees
  worktrees="$(gate_worktrees)"
  for dir in "$(gate_root)"/prepush-gate-*; do
    [ -d "$dir" ] || continue
    gate_in_use "$dir" && continue
    owner="$(cat "$dir/.worktree" 2>/dev/null || true)"
    if [ -z "$owner" ] || ! grep -qxF "$owner" <<<"$worktrees"; then
      printf '%s\n' "$dir"
    fi
  done
}

gate_remove() {
  gate_in_use "$1" && return 0
  rm -rf "$1" 2>/dev/null || echo "==> could not fully prune ${1##*/}; leaving it for the next run" >&2
}

gate_prune_orphans() {
  local dir
  while IFS= read -r dir; do
    [ -n "$dir" ] && gate_remove "$dir"
  done < <(gate_orphans)
  return 0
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
  total="$({ du -sk "${dirs[@]}" 2>/dev/null || true; } | awk '{ s += $1 } END { print s + 0 }')"
  while IFS=' ' read -r _ dir; do
    [ "$total" -gt "$limit_kb" ] || break
    [ "$dir" = "$keep" ] && continue
    gate_in_use "$dir" && continue
    kb="$({ du -sk "$dir" 2>/dev/null || true; } | awk '{ print $1 + 0 }')"
    gate_remove "$dir"
    total=$((total - kb))
  done < <(for dir in "${dirs[@]}"; do
    printf '%s %s\n' "$(gate_mtime "$dir/.worktree" 2>/dev/null || gate_mtime "$dir")" "$dir"
  done | sort -n)
  return 0
}
