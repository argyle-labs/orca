#!/usr/bin/env bash
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
export GIT_LITERAL_PATHSPECS=1

format_blob() {
  case "$1" in
    *.rs) rustfmt --emit stdout ;;
    projects/sdk-go/*.go) gofmt ;;
    *.toml) taplo fmt --stdin-filepath "$1" - ;;
  esac
}

staged=()
while IFS= read -r -d '' path; do
  case "$path" in *.rs | projects/sdk-go/*.go | *.toml) staged+=("$path") ;; esac
done < <(git diff --cached --name-only -z --diff-filter=ACMRT)
[ "${#staged[@]}" -gt 0 ] || exit 0

index_info="$(mktemp)"
checkouts="$(mktemp)"
trap 'rm -f "$index_info" "$checkouts"' EXIT

while IFS= read -r -d '' entry; do
  meta=${entry%%$'\t'*}
  path=${entry#*$'\t'}
  read -r mode blob stage <<<"$meta"
  if [ "$mode" = 120000 ] || [ "$stage" != 0 ]; then continue; fi
  echo "==> format $path"
  formatted="$(git cat-file blob "$blob" | format_blob "$path" | git hash-object -w --no-filters --stdin)"
  [ "$formatted" != "$blob" ] || continue
  printf '%s %s\t%s\0' "$mode" "$formatted" "$path" >>"$index_info"
  if git diff --quiet -- "$path"; then printf '%s\0' "$path" >>"$checkouts"; fi
done < <(git ls-files -s -z -- "${staged[@]}")

git update-index -z --index-info <"$index_info"
git checkout-index -f -z --stdin <"$checkouts"
