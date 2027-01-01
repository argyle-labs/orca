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
mkdir -p "$work/a" "$work/b"
git worktree add -q "$work/a/twin" -b twin-a
git worktree add -q "$work/b/twin" -b twin-b
twin_a="$(cd "$work/a/twin" && pwd -P)"
twin_b="$(cd "$work/b/twin" && pwd -P)"
[ "$(gate_src_for "$twin_a")" != "$(gate_src_for "$twin_b")" ] || fail "two worktrees share one snapshot source"
snapshot_into() {
  gate_claim "$(gate_dir_for "$1")" "$1"
  mkdir -p "$(gate_src_for "$1")"
  printf '%s\n' "$2" >"$(gate_src_for "$1")/commit"
  sleep 1
  [ "$(cat "$(gate_src_for "$1")/commit")" = "$2" ]
  gate_release "$(gate_dir_for "$1")"
}
snapshot_into "$twin_a" commit-a &
pid_a=$!
snapshot_into "$twin_b" commit-b &
pid_b=$!
wait "$pid_a" || fail "a concurrent gate overwrote the first gate's snapshot"
wait "$pid_b" || fail "a concurrent gate overwrote the second gate's snapshot"
[ "$repo" != "$live" ] || fail "fixture worktrees collapsed"
echo "test-prepush-gate-lib: ok"
