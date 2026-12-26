#!/usr/bin/env bash
set -euo pipefail
: "orca-managed: Global git pre-push gate"

ZERO=0000000000000000000000000000000000000000
remote="${1:-origin}"
pushed=""
stdin_buf=""
while read -r lref lsha rref rsha; do
  stdin_buf="$stdin_buf$lref $lsha $rref $rsha
"
  if [ "$lsha" = "$ZERO" ]; then continue; fi
  pushed="$pushed$rref $lsha
"
done

prepush_freshness_guard() {
  if [ -n "${ORCA_PREPUSH_SKIP_FRESH:-}" ]; then return 0; fi
  if [ -z "$pushed" ]; then return 0; fi
  base="$(git rev-parse --abbrev-ref "$remote/HEAD" 2>/dev/null | sed "s#^$remote/##" || true)"
  if [ -z "$base" ] || [ "$base" = "HEAD" ]; then base=main; fi
  if ! git fetch -q "$remote" "$base" 2>/dev/null; then return 0; fi
  base_sha="$(git rev-parse -q --verify FETCH_HEAD 2>/dev/null || true)"
  if [ -z "$base_sha" ]; then return 0; fi
  stale=0
  while read -r rref sha; do
    if [ -z "$sha" ]; then continue; fi
    case "$rref" in refs/heads/archive/*) continue ;; refs/heads/*) ;; *) continue ;; esac
    if [ "$rref" = "refs/heads/$base" ]; then continue; fi
    if git merge-base --is-ancestor "$base_sha" "$sha"; then continue; fi
    behind="$(git rev-list --count "$sha..$base_sha" 2>/dev/null || echo '?')"
    echo "pre-push BLOCKED: branch '${rref#refs/heads/}' ($(git rev-parse --short "$sha")) is $behind commit(s) behind the remote's $base." >&2
    stale=1
  done <<PUSHED
$pushed
PUSHED
  if [ "$stale" = 1 ]; then
    echo "  A PR from a stale branch is out-of-date-with-base. Rebase before pushing:" >&2
    echo "     git fetch <remote> $base && git rebase FETCH_HEAD" >&2
    echo "  (override once with: ORCA_PREPUSH_SKIP_FRESH=1 git push …)" >&2
    exit 1
  fi
}

replay_to() {
  stdin_file="$(mktemp "${TMPDIR:-/tmp}/prepush-stdin.XXXXXX")"
  printf '%s' "$stdin_buf" >"$stdin_file"
  status=0
  "$@" <"$stdin_file" || status=$?
  rm -f "$stdin_file"
  if [ "$status" -ne 0 ]; then exit "$status"; fi
}

in_export() {
  if command -v cargo-workdir >/dev/null 2>&1; then
    cargo-workdir --name "$gate_name" "$export_dir" -- "$@"
  else
    (cd "$export_dir" && "$@")
  fi
}

run_tests() {
  if in_export cargo nextest --version >/dev/null 2>&1; then
    echo "pre-push: cargo nextest run"
    in_export cargo nextest run
  else
    echo "pre-push: cargo test"
    in_export cargo test
  fi
}

run_ci_gate() {
  sha="$1"
  rm -rf "$export_dir"
  mkdir -p "$export_dir"
  git archive "$sha" | tar -x -C "$export_dir"
  echo "pre-push: gating $(git log -1 --format='%h %s' "$sha")"

  echo "pre-push: cargo fmt --check"
  if ! in_export cargo fmt --check; then
    echo "pre-push BLOCKED: formatting drift. Run 'cargo fmt' and re-push." >&2
    exit 1
  fi

  if [ -z "${ORCA_PREPUSH_SKIP_CLIPPY:-}" ]; then
    echo "pre-push: cargo clippy --all-targets -- -D warnings"
    if ! in_export cargo clippy --all-targets -- -D warnings; then
      echo "pre-push BLOCKED: clippy warnings. Fix them and re-push" >&2
      echo "  (or ORCA_PREPUSH_SKIP_CLIPPY=1 git push … if the workspace is mid-refactor)." >&2
      exit 1
    fi
  fi

  if [ -z "${ORCA_PREPUSH_SKIP_TEST:-}" ]; then
    if ! run_tests; then
      echo "pre-push BLOCKED: tests failed. Fix them and re-push" >&2
      echo "  (or ORCA_PREPUSH_SKIP_TEST=1 git push … to skip tests)." >&2
      exit 1
    fi
  fi

  echo "pre-push: gate passed."
}

chain_local_hook() {
  git_dir="$(git rev-parse --absolute-git-dir 2>/dev/null || true)"
  local_hook="${git_dir:+$git_dir/hooks/pre-push}"
  if [ -n "$local_hook" ] && [ -x "$local_hook" ] && [ "$local_hook" != "$0" ]; then
    replay_to "$local_hook" "$@"
  fi
}

root="$(git rev-parse --show-toplevel 2>/dev/null || true)"
origin="$(git config --get remote.origin.url 2>/dev/null || true)"
case "$origin" in
  *argyle-labs*)
    prepush_freshness_guard
    hook_sha=""
    while read -r rref sha; do
      if [ -z "$sha" ]; then continue; fi
      case "$rref" in refs/heads/archive/*) continue ;; refs/heads/*) ;; *) continue ;; esac
      if git cat-file -e "$sha:.githooks/pre-push" 2>/dev/null; then
        hook_sha="$sha"
        break
      fi
    done <<PUSHED
$pushed
PUSHED
    if [ -n "$hook_sha" ]; then
      repo_hook="$(mktemp "${TMPDIR:-/tmp}/prepush-repo-hook.XXXXXX")"
      trap 'rm -f "$repo_hook"' EXIT
      git show "$hook_sha:.githooks/pre-push" >"$repo_hook"
      replay_to bash "$repo_hook" "$@"
      chain_local_hook "$@"
      exit 0
    fi
    gate_name="$(basename "${root:-repo}")-prepush"
    export_dir="$(mktemp -d "${TMPDIR:-/tmp}/prepush-export.XXXXXX")"
    trap 'rm -rf "$export_dir"' EXIT
    gated=" "
    while read -r rref sha; do
      if [ -z "$sha" ]; then continue; fi
      case "$rref" in refs/heads/archive/*) continue ;; refs/heads/*) ;; *) continue ;; esac
      if ! git cat-file -e "$sha:Cargo.toml" 2>/dev/null; then continue; fi
      tree="$(git rev-parse "$sha^{tree}")"
      case "$gated" in *" $tree "*) continue ;; esac
      gated="$gated$tree "
      run_ci_gate "$sha"
    done <<PUSHED
$pushed
PUSHED
    ;;
esac

chain_local_hook "$@"
exit 0
