#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$root/scripts/prepush-gate-lib.sh"
work="$(mktemp -d)"
trap 'chmod -R u+w "$work"; rm -rf "$work"' EXIT

git init -q "$work/repo"
cd "$work/repo"
git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q --allow-empty -m init
git worktree add -q "$work/live" -b live
repo="$(pwd -P)"
live="$(cd "$work/live" && pwd -P)"
gates="$(gate_root)"

gate_claim "$gates/prepush-gate-live" "$live"
gate_release "$gates/prepush-gate-live"
gate_claim "$gates/prepush-gate-gone" "$work/gone"
gate_release "$gates/prepush-gate-gone"
gate_claim "$gates/prepush-gate-busy" "$work/gone-too"
sleep 300 &
busy_pid=$!
printf '%s\n' "$busy_pid" >"$gates/prepush-gate-busy/.lock"
gate_claim "$gates/prepush-gate-stuck" "$work/gone-three"
gate_release "$gates/prepush-gate-stuck"
mkdir -p "$gates/prepush-gate-stuck/sealed"
touch "$gates/prepush-gate-stuck/sealed/file"
chmod a-w "$gates/prepush-gate-stuck/sealed"

fail() {
  echo "test-prepush-gate-lib: $1" >&2
  kill "$busy_pid" 2>/dev/null || true
  exit 1
}

gate_prune_orphans || fail "a failed prune aborted the caller"
[ -d "$gates/prepush-gate-live" ] || fail "pruned the gate dir of a live worktree"
[ ! -d "$gates/prepush-gate-gone" ] || fail "kept the gate dir of a removed worktree"
[ -d "$gates/prepush-gate-busy" ] || fail "pruned a gate dir whose gate is running"

kill "$busy_pid"
wait "$busy_pid" 2>/dev/null || true
gate_prune_orphans || fail "a failed prune aborted the caller"
[ ! -d "$gates/prepush-gate-busy" ] || fail "kept a gate dir whose gate has finished"

git worktree add -q "$work/running" -b running
git worktree add -q "$work/idle" -b idle
gate_claim "$gates/prepush-gate-idle" "$(cd "$work/idle" && pwd -P)"
gate_release "$gates/prepush-gate-idle"
gate_claim "$gates/prepush-gate-running" "$(cd "$work/running" && pwd -P)"
sleep 300 &
busy_pid=$!
printf '%s\n' "$busy_pid" >"$gates/prepush-gate-running/.lock"
ORCA_PREPUSH_GATE_MAX_GB=0 gate_enforce_cap "$gates/prepush-gate-live" || fail "the cap aborted the caller"
[ -d "$gates/prepush-gate-live" ] || fail "the cap removed the gate dir it keeps"
[ -d "$gates/prepush-gate-running" ] || fail "the cap removed a running gate"
[ ! -d "$gates/prepush-gate-idle" ] || fail "the cap kept an idle gate dir over the limit"
kill "$busy_pid"
wait "$busy_pid" 2>/dev/null || true
[ "$repo" != "$live" ] || fail "fixture worktrees collapsed"
echo "test-prepush-gate-lib: ok"
