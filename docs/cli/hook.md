# `orca hook`

Handlers invoked by agent host hooks (session-start, bash-guard, pii-scan, …)

## `orca hook bash-guard`

PreToolUse:Bash: block destructive shell commands against homelab infrastructure

## `orca hook glob-cache-read`

PreToolUse:Glob: serve result from bloodhound cache if available (no-op until cache ported)

## `orca hook glob-cache-write`

PostToolUse:Glob: write glob results to bloodhound cache (no-op until cache ported)

## `orca hook opnsense-guard`

PreToolUse:Bash: block commands targeting the OPNsense network router

## `orca hook pii-scan`

PostToolUse:Write\|Edit: scan written files for PII patterns

## `orca hook secrets-scan`

PreToolUse:Bash(git commit): scan staged changes for secrets

## `orca hook session-start`

UserPromptSubmit: log user prompt to ~/.orca/logs/sessions/

## `orca hook session-stop`

Stop: log last assistant response to ~/.orca/logs/sessions/

## Example

```sh
orca hook bash-guard
```
