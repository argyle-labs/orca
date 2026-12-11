#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
repo="$(mktemp -d)"
trap 'rm -rf "$repo"' EXIT
cd "$repo"
git init -q
git config user.name t
git config user.email t@t
git config commit.gpgsign false
mkdir scripts src
cp "$root/scripts/format-staged.sh" scripts/
cp "$root/rustfmt.toml" .
printf 'fn a() {}\n' >src/partial.rs
printf 'fn same() {}\n' >src/same.rs
ln -s same.rs src/typed.rs
git add -A
git commit -qm init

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

format() {
  /bin/bash scripts/format-staged.sh >/dev/null 2>&1
}

printf 'async  fn a( ) {}\n' >src/partial.rs
git add src/partial.rs
printf 'async  fn a( ) {}\nfn  unstaged( ) {}\n' >src/partial.rs
printf 'fn  full( ) {}\n' >src/full.rs
printf 'fn  plain( ) {}\n' >src/a.rs
printf 'fn  bracket( ) {}\n' >'src/[a].rs'
printf 'fn  target( ) {}\n' >src/target.rs
ln -s target.rs src/link.rs
printf 'fn same() {}\n' >src/same.rs
touch -t 200001010000 src/same.rs src/reference
git add src/full.rs src/a.rs 'src/[a].rs' src/target.rs src/link.rs src/same.rs
format
status=$?

expect "succeeds" 0 "$status"
expect "partial index formatted with the rustfmt.toml edition" "async fn a() {}" "$(git show :src/partial.rs)"
expect "partial worktree untouched" "$(printf 'async  fn a( ) {}\nfn  unstaged( ) {}')" "$(cat src/partial.rs)"
expect "full index formatted" "fn full() {}" "$(git show :src/full.rs)"
expect "full worktree formatted" "fn full() {}" "$(cat src/full.rs)"
expect "literal path a.rs formatted" "fn plain() {}" "$(git show :src/a.rs)"
expect "literal path [a].rs formatted" "fn bracket() {}" "$(git show ':src/[a].rs')"
expect "symlink stays a symlink" 120000 "$(git ls-files -s src/link.rs | cut -d' ' -f1)"
expect "unchanged file not rewritten" "" "$(find src/same.rs -newer src/reference)"

rm src/typed.rs
printf 'fn  typed( ) {}\n' >src/typed.rs
git add src/typed.rs
format
expect "type change from symlink formatted" "fn typed() {}" "$(git show :src/typed.rs)"
expect "type change keeps the regular file mode" 100644 "$(git ls-files -s src/typed.rs | cut -d' ' -f1)"

git config core.autocrlf true
printf 'fn  crlf( ) {}\r\n' >src/crlf.rs
git add src/crlf.rs
printf 'fn  p( ) {}\r\n' >src/crlf_partial.rs
git add src/crlf_partial.rs
printf 'fn  p( ) {}\r\nfn  more( ) {}\r\n' >src/crlf_partial.rs
format
expect "worktree keeps autocrlf line endings" "$(printf 'fn crlf() {}\r')" "$(cat src/crlf.rs)"
expect "CRLF partial index formatted" "fn p() {}" "$(git show :src/crlf_partial.rs)"
expect "CRLF partial worktree untouched" "$(printf 'fn  p( ) {}\r\nfn  more( ) {}\r')" "$(cat src/crlf_partial.rs)"
git config core.autocrlf false

printf 'fn  good( ) {}\n' >src/b.rs
printf 'fn (\n' >src/z.rs
git add src/b.rs src/z.rs
status=0
format || status=$?
expect "fails on unparseable file" 1 "$([ "$status" -ne 0 ] && echo 1 || echo 0)"
expect "no index update after a failure" "fn  good( ) {}" "$(git show :src/b.rs)"
expect "no worktree update after a failure" "fn  good( ) {}" "$(cat src/b.rs)"
exit "$fail"
