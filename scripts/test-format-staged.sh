#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
repo="$(mktemp -d)"
trap 'rm -rf "$repo"' EXIT
cd "$repo"
git init -q
mkdir scripts src
cp "$root/scripts/format-staged.sh" scripts/
printf '[workspace.package]\nedition = "2024"\n' >Cargo.toml
printf 'fn a() {}\n' >src/partial.rs
git add -A
git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -qm init

printf 'async  fn a( ) {}\n' >src/partial.rs
git add src/partial.rs
printf 'async  fn a( ) {}\nfn  unstaged( ) {}\n' >src/partial.rs
printf 'fn  full( ) {}\n' >src/full.rs
git add src/full.rs

/bin/bash scripts/format-staged.sh >/dev/null

fail=0
expect() {
  local name=$1 expected=$2 actual=$3
  if [ "$actual" = "$expected" ]; then
    echo "ok $name"
  else
    printf 'FAIL %s\nexpected: %s\nactual:   %s\n' "$name" "$expected" "$actual"
    fail=1
  fi
}

expect "partial index formatted" "async fn a() {}" "$(git show :src/partial.rs)"
expect "partial worktree untouched" "$(printf 'async  fn a( ) {}\nfn  unstaged( ) {}')" "$(cat src/partial.rs)"
expect "full index formatted" "fn full() {}" "$(git show :src/full.rs)"
expect "full worktree formatted" "fn full() {}" "$(cat src/full.rs)"
exit "$fail"
