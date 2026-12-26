#!/usr/bin/env bash

set -euo pipefail

INPUT=$(cat)

FILE_PATH=$(echo "$INPUT" | python3 -c "
import sys, json
data = json.load(sys.stdin)
inp = data.get('tool_input', {})
# Write uses file_path; Edit uses file_path
print(inp.get('file_path', ''))
" 2>/dev/null || true)

[[ -z "$FILE_PATH" ]] && exit 0
[[ ! -f "$FILE_PATH" ]] && exit 0

case "$FILE_PATH" in
  "$HOME/orca/ai/claude/agents/"*) exit 0 ;;
  "$HOME/orca/ai/claude/commands/"*) exit 0 ;;
  "$HOME/dotfiles/obsidian/ai/claude/agents/"*) exit 0 ;;
  "$HOME/dotfiles/obsidian/ai/claude/commands/"*) exit 0 ;;
  "$HOME/.claude/CLAUDE.md") exit 0 ;;
esac

PATTERNS=(
  '\+?1[-.\s]?\(?\d{3}\)?[-.\s]?\d{3}[-.\s]?\d{4}'
  '\b\d{3}-\d{2}-\d{4}\b'
  'staging\.example\.com'
  're_[A-Za-z0-9]{20,}'
  'sk_live_[A-Za-z0-9]+'
  'pk_live_[A-Za-z0-9]+'
  'Bearer [A-Za-z0-9\-_\.]{20,}'
  '0x[A-Fa-f0-9]{32,}'
)

LOCAL_PATTERNS="$(dirname "$0")/pii-patterns.local"
if [[ -f "$LOCAL_PATTERNS" ]]; then
  while IFS= read -r line; do
    [[ -z "$line" || "$line" == \#* ]] && continue
    PATTERNS+=("$line")
  done <"$LOCAL_PATTERNS"
fi

FINDINGS=""
for PATTERN in "${PATTERNS[@]}"; do
  MATCH=$(grep -nEo "$PATTERN" "$FILE_PATH" 2>/dev/null | head -5 || true)
  if [[ -n "$MATCH" ]]; then
    FINDINGS+="  [PATTERN: $PATTERN]\n$MATCH\n\n"
  fi
done

if [[ -n "$FINDINGS" ]]; then
  {
    echo ""
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo "⚠  PII SCANNER — POTENTIAL SENSITIVE DATA DETECTED"
    echo "   File: $FILE_PATH"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo -e "$FINDINGS"
    echo "Review before committing. Remove or move to GH Actions secret."
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
  } >&2
  exit 2
fi

exit 0
