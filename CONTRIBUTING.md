# Contributing to orca

Thanks for working on orca. This page is the short, current version of how a
change lands. For a codebase orientation, start with the
[developer tour](docs/dev/00-tour.md).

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

## Before you open a PR

The git hooks (installed by `make install`) run a fast local subset; CI runs
the full suite once per PR and reuses the result for identical inputs.

The pre-push hook gates each pushed commit and aims for about a minute warm:

- `cargo fmt --check`, the duplicate-code and shared-types checks, the
  test-scope guard and the duplicate-crate ratchet.
- The clippy lint ratchet (all targets) for the changed crates and every crate
  that depends on them. A new warning fails the push.
- `cargo nextest` for the changed crates and their **direct** dependents only.
  Transitive dependents are tested in CI. This is a deliberate speed trade-off.
- It builds into `target/prepush-gate`, which the hook prunes past 25 GB, so it
  never fights the checkout's own `target/` builds.

A change to the workspace root (`Cargo.toml`, `Cargo.lock`, the toolchain,
`clippy.toml` or the lint baseline) gates the whole workspace locally. If the
hook cannot map changed files to crates, it refuses the push.

CI on the PR runs everything else: the full workspace build and test suite,
the workspace-wide lint ratchet, the drift tests, hakari, cargo-deny and the
repo scripts. CI runs only on pull requests.

To run the full suite locally instead:

```sh
make ci-local  # fmt, lint ratchet, full nextest + doctests, coverage floor
```

For a fast inner loop scoped to changed crates: `./scripts/check-fast.sh` and
`make test-changed`.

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
pipeline cuts RC and stable builds; see `.github/workflows/release.yml`.
