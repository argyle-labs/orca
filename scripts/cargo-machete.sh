#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

scripts/install-lint-tools.sh --check cargo-machete
mapfile -t crates < <(git ls-files '*/Cargo.toml' | grep -v '^projects/workspace-hack/' | xargs -n1 dirname)
cargo machete "${crates[@]}"
