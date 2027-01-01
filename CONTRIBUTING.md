# Contributing to orca

Thanks for working on orca. This page is the short, current version of how a
change lands. For a codebase orientation, start with the
[developer tour](docs/dev/00-tour.md).
The v1 resource model plan is in [docs/dev/resource-model.md](docs/dev/resource-model.md).

## Branch & PR workflow

- **Never commit to `main`.** `main` is protected and only moves through merged
  pull requests. Start every change on a branch:

  ```sh
  git switch -c feat/<short-name>      # or fix/, chore/, docs/, refactor/
  ```

- Push the branch and open a PR **targeting `main`**. CI runs on the PR; a
  green CI run plus review approval is required to merge.
- Keep PRs focused. One logical change per PR makes review (and revert) sane.
- **No AI/Claude attribution** in commit messages, PR titles, or PR bodies.

## Local setup

```sh
make init      # verify/install build prerequisites (Rust, etc.)
make install   # git hooks + toolchain + cargo tooling
make dev       # hot-reload dev mode (Rust :12000)
```

`make dev` / `make run` inject secrets via the 1Password CLI and need
`OP_ACCOUNT` in your environment — see the [README](README.md#development).

### Compile cache

All worktrees share one compile cache: `cargo-slot`, the hooks, `make` and the
repo scripts source `scripts/sccache-env.sh`, which sets
`RUSTC_WRAPPER=sccache` when sccache is installed, with `SCCACHE_DIR` in
`~/.cache/sccache` and `SCCACHE_BASEDIRS` set to the worktree root so the same
crate hits the cache from any worktree. Target dirs stay per worktree: path
crates with the same name in two worktrees would overwrite each other's
fingerprints in a shared one.

The pre-commit hook runs no Rust and no advisory check; PR CI runs cargo-deny on every PR, uncached, so new advisories block at PR time.

## Before you open a PR

The pre-push hook is a fast, scoped gate. Its scope is the branch's own diff,
`git diff $(git merge-base origin/main <sha>) <sha>`, so changes that arrive by
merging main never count. It runs no tests; PR CI runs every test. For each
pushed commit it runs, in parallel:

- rustfmt and the duplicate-code check on the changed files only.
- The shared-types and data-derive checks when Rust or lint files changed; the
  test-scope guard, the duplicate-crate ratchet and the workspace-hack check
  when a `Cargo.toml` or `Cargo.lock` changed. Each static check records a
  stamp of its inputs under the gate dir and is skipped while they match.
- The clippy lint ratchet, through `cargo-slot`, for the changed crates only,
  or the whole workspace when `clippy.toml`, the lint baseline, the workspace
  lints, the toolchain or dependencies changed. PR CI lints their dependents.
- shellcheck and actionlint on the changed scripts and workflows.

Each worktree gets its own snapshot and target dir,
`target/prepush-gate-<worktree>` under the main checkout, sharing sccache, and
a stable `ORCA_HOME` inside it so repeat runs reuse every build. Rust
runs go through `cargo-slot`, which caps the machine at three. The gate removes
dirs whose worktree is gone and, past `ORCA_PREPUSH_GATE_MAX_GB` (default 40),
the least recently used ones. After a passing gate it runs
`scripts/worktree-gc.sh` in the background at low priority; that removes
worktrees under `.worktrees/` and `.claude/worktrees/` that are merged into
`origin/main`, or are clean, fully pushed and idle for 24 hours
(`WORKTREE_GC_IDLE_HOURS`), with their local branch and gate dir. It never
touches a locked worktree or one with uncommitted or unpushed work;
`scripts/worktree-gc.sh --dry-run` lists what it would do.

CI on the PR runs the full workspace build and test suite, the workspace-wide
lint ratchet, the drift tests, hakari, cargo-deny and the repo scripts. CI runs
only on pull requests.

To run the full suite locally anyway (opt-in):

```sh
make ci-local  # fmt, lint ratchet, full nextest + doctests, coverage floor
```

`scripts/prepush-scope.sh <base> <sha>` selects the affected crates: those
owning a changed file plus their reverse deps, from `cargo metadata`. The
pre-push hook, PR CI lint/build/test and `make test-changed` (nextest on that
set, via `cargo-slot`) all use it; CI reuses a crate's result while its input
hash is unchanged. Only toolchain, cargo config or profile changes select all.
`make test-changed` also counts uncommitted and untracked files, and passes
`ARGS` straight to nextest (filters or nextest flags only). Without a sibling
`argyle-labs/.github` checkout the selector clones it into `~/.cache/orca/`.

## Acceptance criteria

A PR is mergeable when **all** of the following hold. These mirror the CI jobs
in [`.github/workflows/ci.yml`](.github/workflows/ci.yml):

- [ ] **Builds** — the Rust workspace builds (the web UI ships as the out-of-process peacock plugin).
- [ ] **Formatting** — `cargo fmt --all --check` and `taplo` are clean.
- [ ] **Lint** — `make lint` passes: no lint count rises, and any count that fell is lowered in `.config/lint-baseline.json`.
      (No nested `if let` where `collapsible_if` applies — use `&&` let-chains.)
- [ ] **Tests pass** — `cargo nextest run --workspace` and `cargo test --doc`
      are all green.
- [ ] **Coverage** — the workspace line-coverage floor is met or raised, never
      lowered; every `.rs` file the PR touches reaches **100% line coverage**
      (`make coverage-touched`). See [coverage policy](docs/coverage-baseline.md).
- [ ] **Docs updated** — user- or contributor-facing behavior changes ship with
      the matching doc update (README, `docs/`, `CRATE_RESPONSIBILITIES.md`,
      `PLUGINS.md`, as applicable). No dangling references to deleted/renamed files.
- [ ] **No private data** — no secrets, hostnames, private IPs, employer/
      personal data, or AI attribution in the diff.
- [ ] **Scoped** — one logical change; no unrelated drive-by edits.

## Commit messages

Use a conventional prefix (`feat:`, `fix:`, `chore:`, `docs:`, `test:`,
`refactor:`) and an imperative summary. Explain *why* in the body when it isn't
obvious from the diff.

## Releases

Releases are **user-owned**. Do not run `make release`, `make deploy`, or
`gh release create` as part of a contribution, and never push tags. The release
pipeline builds each published prerelease once and promotes it to stable without a rebuild; see `.github/workflows/release.yml`.
Releases ship the orca binary and plugin artifacts only; crates are not
published to any registry. Plugins depend on orca from git main:
`plugin-toolkit = { git = "https://github.com/argyle-labs/orca", branch = "main" }`.
