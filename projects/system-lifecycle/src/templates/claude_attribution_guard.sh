#!/usr/bin/env bash
set -euo pipefail
: "orca-managed: Claude attribution guard"

payload=$(cat)

haystack=$(printf '%s' "$payload" | jq -r '
  [
    .tool_input.command // empty,
    .tool_input.content // empty,
    .tool_input.new_string // empty,
    .tool_input.old_string // empty
  ] | join("\n")
')

patterns=(
  'co[-_ ]?authored?[- _]?by'
  'co[-_ ]?authored?'
  'generated[[:space:]]+with.*claude'
  'claude[[:space:]-]?code'
  'claude\.(com|ai)'
  'anthropic\.com'
  '🤖'
)

for pat in "${patterns[@]}"; do
  if printf '%s' "$haystack" | grep -Eiq "$pat"; then
    echo "Blocked: payload contains assistant attribution (matched /$pat/). The operator forbids ALL such attribution -- no trailers, no 'Generated with Claude Code' credits, no 🤖 emoji, no attribution links. Remove it entirely and retry." >&2
    exit 2
  fi
done

exit 0
