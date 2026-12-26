#!/usr/bin/env bash

set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/release-lib.sh"

src="${1:-}"
dest="${2:-$HOME/.local/bin/orca}"

[ -n "$src" ] || { echo "usage: install-binary.sh <source-binary> [destination]" >&2; exit 2; }

install_orca_binary "$src" "$dest"
