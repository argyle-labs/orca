#!/usr/bin/env bash
set -euo pipefail

payload=$(cat)

self_path=$(printf '%s' "$payload" | jq -r '.tool_input.file_path // empty')
case "$self_path" in
  */hooks/block-coauthor.sh|*/hooks/tests/trailer-guard/*) exit 0 ;;
esac

haystack=$(printf '%s' "$payload" | jq -r '
  [
    .tool_input.command // empty,
    .tool_input.content // empty,
    .tool_input.new_string // empty,
    .tool_input.old_string // empty,
    ( .tool_input.edits // [] | map(.new_string // empty) | join("\n") )
  ] | join("\n")
')

patterns=(
  'co[-_ ]?authored([-_ ]?by)?'
  '(generated|assisted|authored|written|created|made)[-_ ]?(with|by)[^\n]{0,40}(claude|anthropic|chatgpt|openai|copilot|gpt|gemini|\bll?m\b|\bai\b|assistant|cursor|codex)'
  '🤖'
  'claude\.com/claude-code'
  'claude\.ai/(code|chat)'
  'anthropic\.com/(claude|claude-code)'
  'noreply@anthropic\.com'
  '^(co[-_ ]?authored[-_ ]?by|generated[-_ ]?by|assisted[-_ ]?by|created[-_ ]?by)[[:space:]]*:'
)

for pat in "${patterns[@]}"; do
  if printf '%s' "$haystack" | grep -Eiq "$pat"; then
    {
      echo "Blocked: payload contains an authorship/attribution trailer."
      echo "Matched pattern: /$pat/i"
      echo "User forbids ANY assistant-attribution trailer in commits, PRs, issues, or files."
      echo "Strip the credit line (author trailer, 'Generated with ...', robot emoji, attribution links) and retry."
    } >&2
    exit 2
  fi
done

exit 0
