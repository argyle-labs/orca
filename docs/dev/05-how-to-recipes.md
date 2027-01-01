# How-To Recipes

Step-by-step instructions for five common development tasks. Each recipe covers the files you touch, in order.

---

## Recipe 1: Add a Resource

A resource is one Rust type under `#[orca::object(resource = ...)]`; that
declaration gives its `/v1` path, MCP tool and CLI command. The keys, verbs and
sub-resources are in [the orca macros](../orca-macros.md) and
[the resource model](resource-model.md). Plugins never add one: they implement
[seams](../seams/index.md) that feed an existing resource.

### Step 1: Declare it in the owning domain crate

Put the type with the domain it belongs to, following an existing resource such
as `users` in [`projects/auth/src/users.rs`](../../projects/auth/src/users.rs).

### Step 2: Make sure the crate is linked

The resource registers via `inventory` at link time. If the domain crate is already a dependency of the `server` binary (most are), nothing more is needed. A brand-new crate must be added to [`projects/server/Cargo.toml`](../../projects/server/Cargo.toml) and referenced so the linker keeps its inventory entries.

`projects/server/src/link_all.rs` is generated and committed; when it is stale the `orca-server` build fails and prints the `cp` command that refreshes it from `OUT_DIR`, then commit the result.

### Step 3: Record it

Add its rows to [`dev/api-cutover-gaps/README.md`](api-cutover-gaps/README.md) as `built`; `openapi_emit` fails when a spec `/v1` path has no row. The generated [REST](../api/index.md), [MCP](../mcp/index.md) and [CLI](../cli/index.md) references list it.

---

## Recipe 2: Add an HTTP Route

Data operations belong in a resource (Recipe 1).

A fixed route is for what stands outside the resources: health, the OpenAPI document, auth bootstrap, asset and proxy routes. See `ping_handler` in [`projects/server/src/serve/mod.rs`](../../projects/server/src/serve/mod.rs).

### Step 1: Write the handler

Add an axum handler (an `async fn` returning something that implements `IntoResponse`). Extract shared state with `State<…>` and per-request values with `Extension<…>` (see [patterns §2](02-patterns.md#2-extension-injection-axum-extensiont--statet)).

### Step 2: Register the route

Annotate the handler with `#[orca::route("/api/my-thing", auth = Public)]` (or `auth = Session`) and add the path to `EXPECTED_ROUTES` in `serve/mod.rs`; `verify_routes` fails the build of the router when the two disagree.

### Step 3: Verify

```bash
cargo check -p orca-server
cargo run -- serve --dev
curl http://localhost:12000/api/my-thing
```

---

## Recipe 3: Add a CLI Subcommand

Resource commands come from their declaration. Add a hand-written subcommand only for a top-level verb outside the resources (like `daemon` or `openapi`).

### Step 1: Add a variant to `Command`

In [`projects/server/src/main.rs`](../../projects/server/src/main.rs), add a variant to the `Command` enum (near the other subcommands). Set its `--help` text with `#[command(about = "...")]`; `#[arg(...)]` attributes control clap parsing, and `#[arg(help = "...")]` sets each flag's help. Doc comments are not help text.

### Step 2: Dispatch it

In the `match cli.command` block in `main.rs`, add an arm for your new variant that calls the handling code. Keep the handler logic in the appropriate domain crate and call into it from the arm.

### Step 3: Verify

```bash
cargo run -- my-command --help
cargo run -- my-command some-target
```

---

## Recipe 4: Add or Override an Agent

An agent is a Markdown file with YAML frontmatter — the persona and system prompt for one AI character. The canonical `wolf`/`otter`/… roster lives in the external `argyle-labs/agents` plugin, which contributes it over the `agents.register` capability; core resolves prompts against that roster and user overrides (see [domain concepts → Agents](04-domain-concepts.md#agents-named-system-prompts)). An agent can come from two places:

### Option A: Runtime override (no rebuild)

Drop a file at `~/.orca/agents/<name>.md`:

```markdown
---
name: myagent
description: One-line description shown by the agent listing tools.
tools: Read, Glob, Grep, Bash
model: inherit
color: blue
---

You are MyAgent. [system prompt here.]
```

`load_agent_prompt` (in [`projects/agents/src/resolve.rs`](../../projects/agents/src/resolve.rs)) checks override directories before the registered roster, so the file takes effect immediately. This is the fast iteration loop — edit and re-run, no build.

### Option B: Ship it in the agents plugin

To make an agent part of the standard roster, add its `.md` to the `argyle-labs/agents` plugin, which owns the roster and registers it into core over the `agents.register` capability.

---

## Recipe 5: Add a Doc Page

Docs live under [`docs/`](../) and are embedded into the binary at compile time by `rust-embed` in [`projects/files/src/embedded.rs`](../../projects/files/src/embedded.rs) (`#[folder = "../../docs"]`).

### Step 1: Create the file

Place it in the right directory — `docs/` (top level), `docs/dev/` (developer docs), `docs/dev/01-primer/` (Rust primer). Use a numeric prefix to control sort order (`06-my-topic.md`). Follow [`DOCUMENTATION-GUIDELINES.md`](../DOCUMENTATION-GUIDELINES.md): the first line must be `# Your Title` — the doc system extracts the title from the first `# ` line (see `embedded.rs`); otherwise the filename is used.

### Step 2: Index it

Link the new page from wherever its section is indexed so it's discoverable — an unlinked doc effectively doesn't exist. See the structure rules in [`DOCUMENTATION-GUIDELINES.md`](../DOCUMENTATION-GUIDELINES.md).

### Step 3: Rebuild and verify

`rust-embed` re-embeds the whole `docs/` tree on every build — no code change needed to register the file.

```bash
cargo build -p orca-server
cargo run -- serve --dev      # then browse the docs surface
```

---

## Common Pitfalls

**A resource that never appears:** if a new resource doesn't show up on any surface, its crate's inventory entries were probably dropped by the linker — make sure the crate is a real dependency of the `server` binary and actually referenced.

**Moving vs borrowing:** a "value used after move" error usually means you need to clone instead of move. See [Ownership and Borrowing](01-primer/01-ownership-and-borrowing.md).

**Async in sync context:** calling an `async fn` without `.await` yields a "future is not used" warning; adding `.await` inside a non-async fn is a compile error.

**Missing `pub`:** functions imported from another module must be `pub`.

**Route conflicts:** axum matches some route patterns in registration order. If a new fixed route never matches, check that a more general route isn't catching it first.
