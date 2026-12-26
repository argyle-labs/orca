#!/usr/bin/env bash
set -euo pipefail

WT="${1:-$(pwd)}"
IMG="rust:1.95-bookworm"

docker run --rm \
  -v "${WT}:/src" \
  -v orca-cov-registry:/usr/local/cargo/registry \
  -v orca-cov-target:/target \
  -e CARGO_TARGET_DIR=/target \
  -w /src \
  "${IMG}" \
  bash -euo pipefail -c '
    rustup component add llvm-tools-preview >/dev/null 2>&1 || true
    if ! command -v cargo-nextest >/dev/null 2>&1; then
      case "$(uname -m)" in
        aarch64|arm64) NT_URL="https://get.nexte.st/latest/linux-arm" ;;
        *)             NT_URL="https://get.nexte.st/latest/linux" ;;
      esac
      curl -sSL "$NT_URL" | tar zxf - -C /usr/local/cargo/bin
    fi
    if ! command -v cargo-llvm-cov >/dev/null 2>&1; then
      ARCH="$(uname -m)"; TRIPLE="${ARCH}-unknown-linux-gnu"
      curl -sSL "https://github.com/taiki-e/cargo-llvm-cov/releases/latest/download/cargo-llvm-cov-${TRIPLE}.tar.gz" | tar zxf - -C /usr/local/cargo/bin
    fi
    cargo llvm-cov nextest --no-report --locked --workspace --no-fail-fast
    cargo llvm-cov report
  '
