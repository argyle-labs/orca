#!/usr/bin/env bash
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

rust_edition() {
  sed -n 's/^edition *= *"\([0-9]*\)".*/\1/p' Cargo.toml | head -n 1
}

format_staged() {
  local path=$1 mode blob fully_staged=0
  shift
  git diff --quiet -- "$path" && fully_staged=1
  mode="$(git ls-files -s -- "$path" | cut -d' ' -f1)"
  blob="$(git show ":$path" | "$@" | git hash-object -w --stdin)"
  git update-index --cacheinfo "$mode,$blob,$path"
  [ "$fully_staged" -eq 0 ] || git cat-file blob "$blob" >"$path"
}

edition=""
while IFS= read -r -d '' path; do
  case "$path" in
    *.rs)
      [ -n "$edition" ] || edition="$(rust_edition)"
      echo "==> rustfmt $path"
      format_staged "$path" rustfmt --edition "$edition" --emit stdout
      ;;
    projects/sdk-go/*.go)
      echo "==> gofmt $path"
      format_staged "$path" gofmt
      ;;
    *.toml)
      echo "==> taplo $path"
      format_staged "$path" taplo fmt --stdin-filepath "$path" -
      ;;
  esac
done < <(git diff --cached --name-only -z --diff-filter=ACMR)
