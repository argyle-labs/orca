#!/usr/bin/env bash
set -euo pipefail

dry_run=""
case "${1:-}" in
  --dry-run) dry_run=1 ;;
  "") ;;
  *)
    echo "usage: scripts/worktree-gc.sh [--dry-run]" >&2
    exit 2
    ;;
esac

. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/prepush-gate-lib.sh"
self="$(git rev-parse --show-toplevel)"
repo="$(gate_repo_root)"
cd "$repo"
idle_secs=$((${WORKTREE_GC_IDLE_HOURS:-24} * 3600))
merged_idle_secs=$((${WORKTREE_GC_MERGED_IDLE_HOURS:-1} * 3600))
now="$(date +%s)"

GIT_TERMINAL_PROMPT=0 git fetch --quiet --prune origin 2>/dev/null || echo "warning: could not fetch origin; using local remote-tracking refs" >&2

last_activity() {
  local path="$1" gitdir latest stamp f
  gitdir="$(git -C "$path" rev-parse --absolute-git-dir)"
  latest="$(git -C "$path" log -1 --format=%ct HEAD)"
  for f in "$gitdir/HEAD" "$gitdir/logs/HEAD"; do
    [ -e "$f" ] || continue
    stamp="$(gate_mtime "$f")"
    [ "$stamp" -gt "$latest" ] && latest="$stamp"
  done
  printf '%s\n' "$latest"
}

verdict() {
  local path="$1" locked="$2" unpushed idle
  if [ "$path" = "$self" ]; then echo "keep current worktree"; return; fi
  if [ -n "$locked" ]; then echo "keep locked"; return; fi
  if [ -n "$(git -C "$path" --no-optional-locks status --porcelain)" ]; then echo "keep uncommitted changes"; return; fi
  unpushed="$(git -C "$path" rev-list --count HEAD --not --remotes)"
  if [ "$unpushed" -gt 0 ]; then echo "keep $unpushed unpushed commit(s)"; return; fi
  idle=$((now - $(last_activity "$path")))
  if git merge-base --is-ancestor "$(git -C "$path" rev-parse HEAD)" origin/main && [ "$idle" -ge "$merged_idle_secs" ]; then
    echo "remove merged into origin/main"
  elif [ "$idle" -ge "$idle_secs" ]; then
    echo "remove pushed, clean, idle $((idle / 3600))h"
  else
    echo "keep active $((idle / 3600))h ago"
  fi
}

collect() {
  local path="" branch="" locked="" line
  while IFS= read -r line; do
    case "$line" in
      "worktree "*) path="${line#worktree }"; branch=""; locked="" ;;
      "branch refs/heads/"*) branch="${line#branch refs/heads/}" ;;
      locked*) locked=1 ;;
      "")
        case "$path" in
          "$repo"/.worktrees/* | "$repo"/.claude/worktrees/*)
            [ -d "$path" ] && printf '%s\t%s\t%s\n' "$path" "${branch:--}" "${locked:--}"
            ;;
        esac
        path=""
        ;;
    esac
  done < <(git worktree list --porcelain; echo)
}

while IFS=$'\t' read -r path branch locked; do
  [ "$locked" = - ] && locked=""
  read -r action reason <<<"$(verdict "$path" "$locked")"
  printf '%-6s %s [%s] %s\n' "$action" "${path#"$repo"/}" "$branch" "$reason"
  [ "$action" = remove ] || continue
  [ -n "$dry_run" ] && continue
  git worktree remove "$path"
  [ "$branch" = - ] || git branch -D "$branch" >/dev/null
  gate_remove "$(gate_dir_for "$path")"
done < <(collect)

while IFS= read -r dir; do
  [ -n "$dir" ] || continue
  echo "remove orphan gate dir ${dir#"$repo"/}"
done < <(gate_orphans)
if [ -z "$dry_run" ]; then
  git worktree prune
  gate_prune_orphans
  gate_enforce_cap ""
fi
