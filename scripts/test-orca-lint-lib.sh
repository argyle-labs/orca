#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$root/lint/orca-lint-lib.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

git init -q "$work/sub"
git -C "$work/sub" -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q --allow-empty -m s
git init -q "$work/repo"
cd "$work/repo"
git config user.name t
git config user.email t@t
git config commit.gpgsign false
mkdir .githooks
printf 'echo a\n' >a.sh
printf 'echo b\n' >b.bash
printf 'echo x\n' >'tab	name.sh'
printf 'gone\n' >gone.sh
printf '#!/bin/sh\necho hook\n' >.githooks/pre-commit
printf '#!/usr/bin/env python3\nprint()\n' >.githooks/helper
printf '#!/usr/bin/env -S bash -e\necho env\n' >tool
printf '#!/usr/bin/env python3 sh\nprint()\n' >notshell
printf '#!/usr/bin/fish\necho\n' >fishy
git -c protocol.file.allow=always submodule add -q "$work/sub" sub.sh
git add -A
git commit -qm init
rm gone.sh
printf 'echo base\n' >conflict.sh
git add conflict.sh
git commit -qm base
git checkout -qb other
printf 'echo other\n' >conflict.sh
git commit -qam other
git checkout -q -
printf 'echo main\n' >conflict.sh
git commit -qam main
git merge -q other >/dev/null 2>&1 || true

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

listed() {
  "$@" | tr '\0' '\n' | sort | tr '\n' ' '
}

expect "tracked_files skips missing, submodule and unmerged entries and keeps tab names" \
  "a.sh tab	name.sh " "$(listed tracked_files '*.sh')"
expect "shell_scripts covers extensions and shell shebangs only" \
  ".githooks/pre-commit a.sh b.bash tab	name.sh tool " "$(listed shell_scripts)"

printf 'echo ok\n# shellcheck source=a.sh\n' >clean.sh
printf '#  shellcheck disable=SC2086\n' >dirty.sh
status=0
no_directives clean.sh >/dev/null 2>&1 || status=$?
expect "no_directives passes without disable directives" 0 "$status"
status=0
no_directives clean.sh dirty.sh >/dev/null 2>&1 || status=$?
expect "no_directives fails on a disable directive" 1 "$status"
exit "$fail"
