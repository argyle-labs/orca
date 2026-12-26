#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
bin="$(cargo build --locked -q -p orca-server --bin orca --message-format=json-render-diagnostics \
  | jq -r 'select(.reason == "compiler-artifact" and .executable != null and .target.name == "orca") | .executable')"
home="$(mktemp -d "${TMPDIR:-/tmp}/orca-openapi.XXXXXX")"
trap 'rm -rf "$home"' EXIT
HOME="$home" ORCA_HOME="$home/orca" "$bin" openapi emit > openapi.json.tmp
mv openapi.json.tmp openapi.json
echo "wrote openapi.json"
