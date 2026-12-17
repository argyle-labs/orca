#!/usr/bin/env bash
set -euo pipefail
out="$1"
shift
RUSTC_WORKSPACE_WRAPPER="${RUSTC_WORKSPACE_WRAPPER:-$(rustup which clippy-driver 2>/dev/null || command -v clippy-driver)}"
export RUSTC_WORKSPACE_WRAPPER
: >"$out"
cargo test --locked --no-run --timings --all-targets "$@" --message-format=json >>"$out"
cargo test --locked --no-run --timings --all-features --all-targets "$@" --message-format=json >>"$out"
