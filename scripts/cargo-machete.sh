#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

scripts/install-lint-tools.sh --check cargo-machete
crates=()
while IFS= read -r manifest; do
  grep -q '^\[package\]' "$manifest" && crates+=("$(dirname "$manifest")")
done < <(git ls-files 'Cargo.toml' '*/Cargo.toml' | grep -v '^projects/workspace-hack/')
cargo machete "${crates[@]}"
