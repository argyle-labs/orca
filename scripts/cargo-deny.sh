#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

scripts/install-lint-tools.sh --check cargo-deny
config="$(mktemp)"
trap 'rm -f "$config"' EXIT
node --experimental-strip-types --no-warnings lint/deny-config.ts lint/rules/deny.toml .config/lint/deny.toml "$config"
cargo deny --locked --config "$config" check "$@"
