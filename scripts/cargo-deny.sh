#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

scripts/install-lint-tools.sh --check cargo-deny
cargo deny --locked --config .config/lint/deny.toml check "$@"
