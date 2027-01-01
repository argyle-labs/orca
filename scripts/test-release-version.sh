#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
scratch="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$scratch"' EXIT

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

workspace_version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -1)"
released="$(cargo metadata --no-deps --offline --format-version=1 --manifest-path "$root/Cargo.toml" \
  | jq -r --arg v "$workspace_version" '[.packages[] | select(.version == $v) | .name] | sort | join(" ")')"
[ "$released" = "orca-server orca-wol-helper" ] \
  || fail "crates at the release version $workspace_version: '$released', want 'orca-server orca-wol-helper'"
unpinned="$(cargo metadata --no-deps --offline --format-version=1 --manifest-path "$root/Cargo.toml" \
  | jq -r --arg v "$workspace_version" '[.packages[] | select(.version != $v and .version != "0.0.0" and .name != "orca-workspace-hack") | .name] | join(" ")')"
[ -z "$unpinned" ] || fail "library crates off 0.0.0: $unpinned"

cd "$scratch"
mkdir -p lib/src bin/src
printf '[workspace]\nmembers = ["lib", "bin"]\nresolver = "2"\n\n[workspace.package]\nversion = "1.0.0"\nedition = "2021"\n' >Cargo.toml
printf '[package]\nname = "lib"\nversion = "0.0.0"\nedition.workspace = true\n' >lib/Cargo.toml
echo 'pub fn version() -> &'"'"'static str { env!("CARGO_PKG_VERSION") }' >lib/src/lib.rs
printf '[package]\nname = "bin"\nversion.workspace = true\nedition.workspace = true\n\n[dependencies]\nlib = { path = "../lib" }\n' >bin/Cargo.toml
echo 'fn main() { println!("{} {}", env!("CARGO_PKG_VERSION"), lib::version()); }' >bin/src/main.rs
export CARGO_TARGET_DIR="$scratch/target"
export RUSTC_WORKSPACE_WRAPPER=env
cargo build -q --offline

sed -i.bak 's/^version = ".*"/version = "1.0.1"/' Cargo.toml
fresh="$(cargo build --offline --message-format=json \
  | jq -r 'select(.reason == "compiler-artifact" and (.target.kind | index("build-script") | not)) | "\(.target.name)=\(.fresh)"' \
  | sort | tr '\n' ' ')"
[ "$fresh" = "bin=false lib=true " ] || fail "after a bump: $fresh, want only the binary rebuilt"
[ "$(cargo run -q --offline --bin bin)" = "1.0.1 0.0.0" ] || fail "the binary does not report the bumped version"

echo "ok: a version bump rebuilds only the binary crates"
