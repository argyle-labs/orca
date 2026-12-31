# Orca — orca project

Load the `FRONTEND` config doc for frontend conventions via the `config_detail` tool over the `orca` MCP (use `config_list` to find it).

Working directory: `~/code/argyle-labs/orca`. Parallel work uses in-repo worktrees at `.worktrees/<branch>` (git-ignored) with `git config --worktree core.hooksPath $PWD/.githooks`; remove the worktree and delete its branch when done.

The pre-push hook is a fast gate scoped to the branch's own diff against `origin/main`: fmt and duplicate-code on changed files, the cheap repo checks when their inputs changed, the clippy ratchet for changed crates and their dependents, and nextest for changed crates plus direct dependents only, in a per-worktree `target/prepush-gate-<worktree>`. The full suite runs once in PR CI; `make ci-local` runs it locally. See [CONTRIBUTING.md](CONTRIBUTING.md#before-you-open-a-pr).

MCP server: `orca` (HTTP, served by the daemon at `/api/mcp`; port in `~/.orca/http.port`).

## Rust style rules

- Never write nested `if` / `if let` when clippy's `collapsible_if` lint applies. Always collapse using `&&` let-chains: `if cond && let Some(x) = expr { ... }`.
- NO COMMENTS. There are exceptions, but each one must be asked for every time.
