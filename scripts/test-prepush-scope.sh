#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
scratch="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$scratch"' EXIT
repo="$scratch/repo"
gdep="$scratch/gdep"
export CARGO_HOME="$scratch/cargo-home"
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1

commit_all() {
  git add -A
  git commit -qm "$1"
}

init_repo() {
  mkdir -p "$1"
  cd "$1"
  git init -q
  git config commit.gpgsign false
}

init_repo "$gdep"
mkdir src
printf '[package]\nname = "g"\nversion = "1.0.0"\nedition = "2021"\n' >Cargo.toml
: >src/lib.rs
commit_all g

init_repo "$repo"
mkdir -p a/src b/src c/src d/src .cargo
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
members = ["a", "b", "c", "d"]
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
printf '[package]\nname = "d"\nversion = "0.2.26"\nedition = "2021"\n\n[dependencies]\ng = { git = "file://%s" }\n' "$gdep" >d/Cargo.toml
echo 'pub const R: &str = include_str!("../../root.txt");' >a/src/lib.rs
echo r >root.txt
echo 'pub fn b() {}' >b/src/lib.rs
: >c/src/lib.rs
: >d/src/lib.rs
: >clippy.toml
cargo generate-lockfile -q
commit_all base
base="$(git rev-parse HEAD)"

crates() {
  local purpose=$1 name
  shift
  for name in "$@"; do echo "crate $name for=$purpose"; done
}

fail=0
expect() {
  local name=$1 expected=$2 actual
  commit_all "$name"
  actual="$(env -u RUSTUP_TOOLCHAIN "$root/scripts/prepush-scope.sh" "$base" HEAD)"
  if [ "$actual" = "$expected" ]; then
    echo "ok $name"
  else
    printf 'FAIL %s\nexpected: %s\nactual:   %s\n' "$name" "$expected" "$actual"
    fail=1
  fi
  git reset -q --hard "$base"
  git clean -qfd
}

sed -i.bak 's/0\.2\.26/0.2.27/' Cargo.toml b/Cargo.toml c/Cargo.toml d/Cargo.toml
rm -f ./*.bak ./*/*.bak
cargo update -q --workspace --offline
expect "a version-only change selects no crate" ""

echo 'pub fn b2() {}' >>b/src/lib.rs
expect "a source change selects its crate" "$(crates clippy b; crates test b)"

printf '[features]\nx = []\n' >>b/Cargo.toml
expect "a non-version manifest change selects its crate" "$(crates clippy b; crates test b)"

echo 'pub fn a2() {}' >>a/src/lib.rs
expect "a source change selects its crate and its dependents" "$(crates clippy a b; crates test a b)"

vendor 1.0.1
cargo update -q --offline -p ext
expect "a lockfile bump selects only the crates using it" "$(crates clippy c; crates test c)"

mkdir -p ext-local/src
printf '[package]\nname = "ext"\nversion = "1.0.0"\nedition = "2021"\n' >ext-local/Cargo.toml
: >ext-local/src/lib.rs
printf '\n[patch.crates-io]\next = { path = "ext-local" }\n' >>Cargo.toml
cargo update -q --offline -p ext
expect "a patch selects only the crates using the patched crate" "$(crates clippy c; crates test c)"

(cd "$gdep" && echo 'pub fn g2() {}' >>src/lib.rs && commit_all g2)
cargo update -q -p g
expect "a git rev bump selects only the crates using it" "$(crates clippy d; crates test d)"

printf '\n[profile.dev.package.ext]\nopt-level = 1\n' >>Cargo.toml
expect "a per-package profile change selects the crates using that package" "$(crates clippy c; crates test c)"

printf '\n[workspace.lints.clippy]\nall = "warn"\n' >>Cargo.toml
expect "a workspace lints change widens clippy only" "scope for=clippy workspace lints apply to every crate
$(crates clippy a b c d)"

echo 'msrv = "1.80"' >clippy.toml
expect "a lint-only change selects no test" "scope for=clippy lint config applies to every crate
$(crates clippy a b c d)"

mkdir crates
git mv b crates/b
sed -i.bak 's/"b", /"crates\/b", /' Cargo.toml
rm -f Cargo.toml.bak
expect "a moved crate selects only that crate" "$(crates clippy b; crates test b)"

echo r2 >root.txt
expect "a root file a crate includes selects that crate and its dependents" "$(crates clippy a b; crates test a b)"

printf '\n[profile.dev]\nopt-level = 1\n' >>Cargo.toml
expect "a whole-profile change selects every crate" "scope for=clippy,test profile settings apply to every crate
$(crates clippy a b c d; crates test a b c d)"

echo 'ext2 = "1"' >>c/Cargo.toml
printf '\n[workspace.metadata]\nx = 1\n' >>Cargo.toml
expect "an unresolvable graph falls back to every crate" "scope for=clippy,test the resolved dependency graph could not be compared
$(crates clippy a b c d; crates test a b c d)" 2>/dev/null

mkdir -p .github/workflows docs
echo 'on: push' >.github/workflows/ci.yml
echo '# notes' >docs/notes.md
expect "a CI and docs change selects no crate" ""

cd "$root"
expect_in_repo() {
  local name=$1 wanted=$2 file tree head index="$scratch/index"
  shift 2
  GIT_INDEX_FILE="$index" git read-tree HEAD
  for file in "$@"; do
    GIT_INDEX_FILE="$index" git update-index --cacheinfo "100644,$(printf 'changed\n' | git hash-object -w --stdin),$file"
  done
  tree="$(GIT_INDEX_FILE="$index" git write-tree)"
  head="$(git commit-tree "$tree" -p HEAD -m "$name")"
  if env -u RUSTUP_TOOLCHAIN "$root/scripts/prepush-scope.sh" HEAD "$head" | grep -qx "crate $wanted for=test"; then
    echo "ok $name"
  else
    echo "FAIL $name: $wanted not selected"
    fail=1
  fi
}
expect_in_repo "openapi.json selects the server" orca-server openapi.json
expect_in_repo "plugin_sig fixtures select rollout" orca-rollout projects/system-plugins/tests/fixtures/plugin_sig/demo

exit "$fail"
