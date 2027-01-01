# One Binary Per Host

> Status: **Living doc.** Why orca ships as one binary per host, and the build sequence.

orca core is one deployable binary per host — its functionality is
augmented by composable, out-of-process plugins. The daemon itself
needs no separate web server process, no node runtime at the target
machine, and no docker requirement.

## How it works

The orca-core binary has no separate web server process, no node
runtime at the target, and no docker requirement for the daemon — but
it is not a closed box: capabilities are composed from out-of-process
plugins. The web UI is served by
the out-of-process **peacock** plugin (repo
[argyle-labs/peacock](https://github.com/argyle-labs/peacock)),
which registers `contract::web` and owns the root route `/`. orca
core serves the UI by proxying unmatched `/` requests to peacock's
`WebProvider` `render` op. A build with no web plugin registered is
simply headless — the daemon still serves the API, MCP, and mesh.

`rust-embed` bakes the repo docs (`docs/`) and the agent/system config
documents (`config-docs/`) into the binary as `&'static [u8]` slices,
served from the embedded map with no filesystem dependency on the target
host. The agent roster is supplied separately at runtime by the external
`argyle-labs/agents` plugin.

## Build sequence

The release build is driven by `scripts/build-host.sh` and
`scripts/release-lib.sh`:
`cargo build --release` produces the orca binary. The web UI is
built and released independently in the peacock repo (`peacock/ui`
produces the SvelteKit build served by the `WebProvider` `render` op); the orca
binary builds on its own.

## Dev mode

In dev mode the Rust server binds REST/HTTP on `:12000`. peacock
runs its own Vite dev server, which it declares to orca as the web
provider's `dev_upstream`; orca proxies unmatched `/` requests to
that upstream so the browser gets Vite HMR while `/v1/*` and `/api/*` are served
by the Rust server directly.

Per-host dev mode runs a peer on HEAD on its own host.

## Self-update

`projects/system/src/update.rs` handles binary replacement
in-process — orca self-updates without sudo. Channels: stable / beta
(every release; stable is the releases not flagged prerelease). Dev is a *state*, not a channel: see
[Dev mode](dev/06-dev-mode.md). `--version <semver>` pins and bypasses the monotonic-newer
veto. Updates fan
out across the mesh via mesh-relay — non-networked peers update via
a connected relay.

## macOS code signing

Darwin binaries are signed with identifier `wtf.argyle.orca` and the
`Argyle Labs orca Code Signing` identity so macOS TCC grants persist across
updates. The release workflow unlocks
`~/Library/Keychains/orca-codesign.keychain-db` on the macOS runner using the
`ORCA_CODESIGN_KEYCHAIN_PASSWORD` secret. Without the secret, prerelease builds are
ad-hoc signed with a warning and stable releases fail.

Provision the runner once:

```sh
ORCA_CODESIGN_KEYCHAIN_PASSWORD=... ORCA_CODESIGN_P12_PASSWORD=... \
  scripts/macos-codesign-setup.sh identity.p12
```

Self-update re-signs only unsigned binaries, using `ORCA_CODESIGN_IDENTITY`
when set and falling back to ad-hoc signing with the same identifier. Signing happens on
the staged binary before the swap, so a signing failure leaves the installed
binary untouched. Set `ORCA_CODESIGN_REQUIRE_IDENTITY` to `1`, `true`, or
`yes` (case-insensitive) to disable the ad-hoc fallback and fail the update
instead; `0`, `false`, `no`, or empty leave the fallback enabled.

## Why one binary

Deployment is `cp orca ~/.local/bin/orca` (or the equivalent
service-user path for the system-managed daemon). No Docker, no
node runtime at the install target, no separate web server
process. See [`architecture.md`](architecture.md) for the
three-surface tool model that makes this work.
