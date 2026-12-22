#!/usr/bin/env bash
set -euo pipefail

ROOT="$(git rev-parse --show-toplevel)"
TARGET="${CLIPPY_LINUX_TARGET:-x86_64-unknown-linux-gnu}"
OUT="${CLIPPY_LINUX_JSON:-${TMPDIR:-/tmp}/orca-clippy-linux.json}"

command -v cargo-zigbuild >/dev/null || {
  echo "clippy-linux: cargo-zigbuild not installed (cargo install cargo-zigbuild + brew install zig)" >&2
  exit 1
}
openssl_include="${OPENSSL_INCLUDE_DIR:-$(brew --prefix openssl 2>/dev/null)/include}"
[ -f "$openssl_include/openssl/crypto.h" ] || {
  echo "clippy-linux: OpenSSL headers not found (brew install openssl, or set OPENSSL_INCLUDE_DIR)" >&2
  exit 1
}
if [ "$(uname -s)" = "Darwin" ]; then
  ulimit -n "$(sysctl -n kern.maxfilesperproc 2>/dev/null || echo 65536)" 2>/dev/null || true
fi

packages=()
ratchet=()
for c in "$@"; do
  packages+=(-p "$c")
  ratchet+=(--crate "$c")
done
[ "${#packages[@]}" -gt 0 ] || packages=(--workspace)

target_env="$(printf '%s' "$TARGET" | tr '-' '_')"
export "CFLAGS_${target_env}=-I${openssl_include}"

cd "$ROOT"
cargo-zigbuild clippy --locked --all-features --all-targets --target "$TARGET" \
  "${packages[@]}" --message-format=json >"$OUT"
cargo run --locked -q -p orca-lint-ratchet -- check --os linux --root . \
  --from-json "$OUT" --baseline .config/lint-baseline.json ${ratchet[@]+"${ratchet[@]}"}
