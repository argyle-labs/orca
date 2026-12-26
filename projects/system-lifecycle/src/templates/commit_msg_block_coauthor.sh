#!/usr/bin/env bash
set -euo pipefail
: "orca-managed: Global git commit-msg guard"

msg_file="$1"

patterns=(
  'co[-_ ]?authored?[- _]?by'
  'generated[[:space:]]+with.*claude'
  'claude[[:space:]-]?code'
  'claude\.(com|ai)'
  'anthropic\.com'
  '🤖'
)

for pat in "${patterns[@]}"; do
  if grep -qiE "$pat" "$msg_file"; then
    echo "BLOCKED (global commit-msg hook): commit message contains forbidden" >&2
    echo "assistant attribution (matched /$pat/). Remove it and commit again." >&2
    exit 1
  fi
done

git_dir="$(git rev-parse --absolute-git-dir 2>/dev/null || true)"
local_hook="${git_dir:+$git_dir/hooks/commit-msg}"
if [[ -n "$local_hook" && -x "$local_hook" && "$local_hook" != "$0" ]]; then
  exec "$local_hook" "$@"
fi

exit 0
