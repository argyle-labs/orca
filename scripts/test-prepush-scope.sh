#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
repo="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$repo"' EXIT
cd "$repo"
git init -q
git config user.name t
git config user.email t@t
git config commit.gpgsign false
mkdir -p a/src b/src c/src .cargo
vendor() {
  mkdir -p "vendor/ext-$1/src"
  printf '[package]\nname = "ext"\nversion = "%s"\nedition = "2021"\n' "$1" >"vendor/ext-$1/Cargo.toml"
  : >"vendor/ext-$1/src/lib.rs"
  echo '{"files":{},"package":null}' >"vendor/ext-$1/.cargo-checksum.json"
}
vendor 1.0.0
printf '[source.crates-io]\nreplace-with = "vendored"\n\n[source.vendored]\ndirectory = "vendor"\n' >.cargo/config.toml
cat >Cargo.toml <<'T'
[workspace]
members = ["a", "b", "c"]
resolver = "2"

[workspace.package]
version = "0.2.26"
edition = "2021"

[workspace.dependencies]
a = { path = "a", version = "=0.2.26" }
T
printf '[package]\nname = "a"\nversion.workspace = true\nedition.workspace = true\n' >a/Cargo.toml
printf '[package]\nname = "b"\nversion = "0.2.26"\nedition = "2021"\n\n[dependencies]\na = { workspace = true }\n' >b/Cargo.toml
printf '[package]\nname = "c"\nversion = "0.2.26"\nedition = "2021"\n\n[dependencies]\next = "1"\n' >c/Cargo.toml
echo 'pub fn a() {}' >a/src/lib.rs
echo 'pub fn b() {}' >b/src/lib.rs
: >c/src/lib.rs
cargo generate-lockfile -q --offline
git add -A
git commit -qm base
base="$(git rev-parse HEAD)"

fail=0
expect() {
  local name=$1 expected=$2 actual
  git add -A
  git commit -qm "$name"
  actual="$("$root/scripts/prepush-scope.sh" "$base" HEAD)"
  if [ "$actual" = "$expected" ]; then
    echo "ok $name"
  else
    printf 'FAIL %s\nexpected: %s\nactual:   %s\n' "$name" "$expected" "$actual"
    fail=1
  fi
  git reset -q --hard "$base"
}

sed -i.bak 's/0\.2\.26/0.2.27/' Cargo.toml b/Cargo.toml c/Cargo.toml
rm -f ./*.bak ./*/*.bak
cargo update -q --workspace --offline
expect "a version-only change selects no crate" ""

echo 'pub fn b2() {}' >>b/src/lib.rs
expect "a source change selects its crate" "clippy crate b"

printf '[features]\nx = []\n' >>b/Cargo.toml
expect "a non-version manifest change selects its crate" "clippy crate b"

echo 'pub fn a2() {}' >>a/src/lib.rs
expect "a source change selects its crate and its dependents" "clippy crate a
clippy crate b"

vendor 1.0.1
cargo update -q --offline -p ext
expect "a lockfile bump selects only the crates using it" "clippy crate c"

mkdir -p .github/workflows docs
echo 'on: push' >.github/workflows/ci.yml
echo '# notes' >docs/notes.md
expect "a CI and docs change selects no crate" ""

exit "$fail"
