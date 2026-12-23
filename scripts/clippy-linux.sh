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
target_upper="$(printf '%s' "$target_env" | tr '[:lower:]' '[:upper:]')"
export "${target_upper}_OPENSSL_INCLUDE_DIR=${openssl_include}"
export "${target_upper}_OPENSSL_LIB_DIR=${openssl_include%/include}/lib"

cd "$ROOT"
toolchain="$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)"
rustup run "$toolchain" cargo-zigbuild clippy --locked --all-features --all-targets --target "$TARGET" \
  "${packages[@]}" --message-format=json >"$OUT"
status=0
rustup run "$toolchain" cargo run --locked -q -p orca-lint-ratchet -- check --os linux --root . \
  --from-json "$OUT" --baseline .config/lint-baseline.json ${ratchet[@]+"${ratchet[@]}"} || status=$?

linux_only="$(jq -r '
  def sites($os): [.[$os] | to_entries[] | .value | to_entries[] | .key as $lint
    | .value | keys[] | "\($lint) \(.)"] | unique;
  (sites("linux") - sites("macos")) | map(split("#")[0]) | unique[]' .config/lint-baseline.json)"
if [ -n "$linux_only" ]; then
  echo "clippy-linux: baselined Linux-only warnings:" >&2
  jq -r --arg pairs "$linux_only" '
    ($pairs | split("\n")) as $want
    | select(.reason == "compiler-message") | .message
    | select(.code.code != null) | .code.code as $lint
    | .spans[] | select(.is_primary)
    | select(($lint + " " + .file_name) as $k | $want | index($k))
    | "  \(.file_name):\(.line_start) \($lint)"' "$OUT" | sort -u >&2
fi
exit "$status"
