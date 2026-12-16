#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo metadata --format-version 1 --no-deps --locked | jq -r .target_directory
