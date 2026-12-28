# Design Patterns

Orca uses a small set of recurring design patterns. Once you recognize them, the whole codebase becomes predictable: new features follow the same shapes as existing ones. This document names each pattern, shows where it appears, and explains why it exists.

---

## 1. Trait-Based Backend Selection

**Where:** [`projects/model/src/backend/`](../../projects/model/src/backend/)

The model backend pattern separates the *interface* for talking to an LLM from the *implementation* for each specific provider.

The trait is `ModelBackend` in [`projects/model/src/backend/mod.rs`](../../projects/model/src/backend/mod.rs). Its central method is `fn chat<'a>(…) -> BoxFuture<'a, Result<BackendResponse>>` — it takes the message history, tool definitions, a system prompt, a `CancellationToken`, and an `OutputSink`, and returns the model's response. The trait also exposes `name`, `model_id`, and an `is_local` predicate (cloud vs local).

The factory is `build_backend` in the same file. It matches on the `Model` enum and returns a `Box<dyn ModelBackend>`. Three concrete types implement the trait — `ClaudeBackend`, `LMStudioBackend`, and `OllamaBackend` (each in its own file under `backend/`). Session code calls `backend.chat(...)` without knowing which concrete type it holds.

To add a new provider (e.g. OpenAI), implement `ModelBackend` for a new struct — a `fn chat<'a>(…) -> BoxFuture<'a, …>` whose body is `Box::pin(async move { … })` — and add one arm to `build_backend`. Nothing else changes.

**The shape:** trait + factory function returning `Box<dyn Trait>` → callers use the trait, the factory decides the concrete type.

---

## 2. Extension Injection (axum `Extension<T>` / `State<T>`)

**Where:** the HTTP router in [`projects/server/src/serve/mod.rs`](../../projects/server/src/serve/mod.rs) and its middleware in [`projects/server/src/serve/middleware.rs`](../../projects/server/src/serve/middleware.rs)

axum passes shared state to handlers via typed extractors. The router inserts state and middleware injects per-request values; handlers extract them by type in their parameter list.

- `State(pool): State<…>` extracts the shared state registered on the router with `.with_state(...)` — for orca that state is the long-lived `McpPool` used to reach federated servers.
- `Extension(CorrelationId(cid)): Extension<CorrelationId>` extracts the correlation ID that the `correlation_id` middleware layer injected for this request.

axum's extractor system is type-driven: the handler declares what it needs as parameters, axum's compile-time machinery verifies the router provides them, and the runtime injects them.

**The shape:** middleware/router inject typed values into the request; handlers extract them by type from function parameters.

---

## 3. Embedded Resources via `rust-embed`

**Where:** [`projects/files/src/embedded.rs`](../../projects/files/src/embedded.rs) (docs), [`projects/agents/src/embedded.rs`](../../projects/agents/src/embedded.rs) (agent prompts)

Orca bakes some assets into the binary at compile time rather than reading them from disk at runtime.

The docs tree is embedded with `rust-embed`: `embedded.rs` derives `RustEmbed` over `#[folder = "../../docs"]`, exposing `read`, `search`, `tree`, and `list` helpers that [`projects/files/src/lib.rs`](../../projects/files/src/lib.rs) serves through the `files.*` tools. `rust-embed` stores files in a hashmap-like structure keyed by path, so lookup is `O(1)` and re-embedding happens automatically on every build.

Agent prompts use the same idea in [`projects/agents/src/embedded.rs`](../../projects/agents/src/embedded.rs), with a clear ownership boundary: core ships the resolution machinery (`load_agent_prompt`, `strip_frontmatter`) and resolves a prompt against whatever a plugin registers plus any files under `~/.orca/agents/`. The `wolf`/`otter`/… persona `.md` files live in the external `argyle-labs/agents` plugin, which contributes them over the `agents.register` capability.

**The shape:** compile-time embedding → assets baked into the binary, no external files at runtime, instant lookup.

---

## 4. Macro-Driven Tool Dispatch (`#[orca_tool]`)

**Where:** proc-macro crate [`projects/derive/`](../../projects/derive/), runtime crate [`projects/dispatch/`](../../projects/dispatch/)

A tool is a single annotated function. You write `#[orca_tool(id = "…", domain = "…", verb = "…", description = "…")]` above an `async fn` that takes a typed args struct and a `&ToolCtx` and returns a typed `Result`. The macro (in [`projects/derive/src/lib.rs`](../../projects/derive/src/lib.rs)) emits an `inventory` entry at compile time; the runtime (in [`projects/dispatch/`](../../projects/dispatch/)) walks that inventory once at startup and projects **every** surface from it:

- **MCP** — `mcp_definitions()` builds `tools/list`; `dispatch()` / `dispatch_text()` serve `tools/call`.
- **HTTP** — `axum_router(ctx)` mounts one POST route per tool.
- **CLI** — `clap_command()` + `cli_dispatch()` drive `orca exec <name>`.

All of these live in [`projects/dispatch/src/registry.rs`](../../projects/dispatch/src/registry.rs), backed by the `ToolRegistration` inventory slice in [`projects/tool-registry/src/lib.rs`](../../projects/tool-registry/src/lib.rs) and the type-erased `ErasedTool` wrapper in [`projects/tool-registry/src/erased.rs`](../../projects/tool-registry/src/erased.rs). The tool name (`<domain>.<verb>`), its JSON schema, and its handler all come from the one annotated function, so the inventory is the single source of truth for every surface.

The macro pair is split into `derive` (proc-macro) + `dispatch` (runtime) for the same reason `serde-derive` and `serde` are separate: a proc-macro crate exports only macros, so the runtime code lives in its own crate. Args and outputs cross the erased boundary as `utils::json::JsonRpcValue` (see section 7), and callers downcast via serde immediately after dispatch.

**The shape:** annotate one function → one inventory walk projects MCP, HTTP, and CLI surfaces automatically. Adding a tool means adding a function; the inventory wires up every surface.

---

## 5. Builder/Context Assembly

**Where:** [`projects/conversation/src/sessions/context.rs`](../../projects/conversation/src/sessions/context.rs)

`ProjectContext` assembles a system prompt from multiple sources: the agent prompt (resolved from the filesystem, an embedded copy, or a plugin), plus optional project memory from the vault. The `resolve` constructor gathers state (matching a project name against `~/.orca/memory/<name>/MEMORY.md`, exact then fuzzy, else empty), and `build_system_prompt` produces the final string — loading the `wolf` prompt via `agents::resolve::load_agent_prompt` and appending the memory block when present.

**The shape:** a `resolve`/`new` function assembles state from several sources; a `build_*` method produces the final artifact. The struct carries intermediate state; the method emits the output.

---

## 6. Registry Pattern

**Where:** the runtime registry `orca.db` ([`projects/db/`](../../projects/db/)) plus the domain crates that own their tables

Orca keeps runtime state (MCP servers, schemas, plugins, mounts, …) in an encrypted SQLite database, `orca.db`. The [`db`](../../projects/db/) crate provides the thin primitives — pool, schema, migration, replication — while each **domain crate owns its own tables** and CRUD (the ongoing thin-`db` split; see [`CRATE_RESPONSIBILITIES.md`](../../CRATE_RESPONSIBILITIES.md)).

A domain typically exposes its operations as `#[orca_tool]` functions, which — per pattern 4 — automatically appear as CLI verbs, `/api/v1` routes, and MCP tools without any per-surface wiring.

**The shape:** SQLite table owned by a domain crate → `#[orca_tool]` functions over it → CLI, HTTP, and MCP surfaces projected by the dispatch runtime.

---

## 7. Dynamic JSON Boundaries (`utils::json`)

**Where:** [`projects/utils/src/json.rs`](../../projects/utils/src/json.rs)

`clippy.toml` disallows `serde_json::Value`: a payload with a fixed shape is a typed `#[orca_struct]` (pattern 8). Some data is genuinely dynamic, and for those seams `utils::json` names one boundary type per domain:

| Type | Domain |
|------|--------|
| `JsonRpcValue` / `JsonRpcObject` | JSON-RPC, MCP, and plugin-invoke wire payloads: tool args/results, `RemoteExec`, capability calls |
| `OpenApiDoc` / `OpenApiObject` | Raw OpenAPI documents and the nodes walked while building or pruning them |
| `JsonSchemaDoc` | JSON Schema documents and the instances validated against them |
| `GraphqlValue` | GraphQL variables, responses, and introspection results |
| `UpstreamJson` / `UpstreamObject` | Third-party HTTP bodies whose schema orca does not own |
| `ReplicaJson` / `ReplicaObject` | Heterogeneous SQL rows carried in mesh replication bundles |
| `ConfigJson` | Config-store documents validated against per-noun schemas |

`serde_json::Value` is named in exactly one place, the private alias these all resolve to. Everywhere else names the domain type, so `grep` for a boundary type finds every dynamic seam in that domain. Generated code reaches them as `::plugin_toolkit::json::*` or `::macro_runtime::json::*`.

**The shape:** if you can write the struct, write the struct. Reach for a `utils::json` type only when the upstream shape is genuinely open, and pick the domain it belongs to.

## 8. Data Types (`#[orca_struct]`)

**Where:** [`projects/derive-support/src/plugin_struct.rs`](../../projects/derive-support/src/plugin_struct.rs)

Every struct or enum that derives `Serialize` or `Deserialize` is declared with one attribute, never a hand-written serde derive. `lint/data-derives.ts` fails orca pre-push, CI and plugin `orca-lint` on any hand-written `Serialize` or `Deserialize` derive, even beside `#[orca_struct]`, including split `#[derive]` lines, `cfg_attr` derives and renamed imports. Only the macro implementation files in `projects/derive*/src` are exempt.

```rust
#[derive::orca_struct(eq, description = "One mounted share.")]
pub struct Mount {
    #[orca(description = "Absolute mount point.")]
    pub path: String,
    #[orca(optional, description = "Owning service, when one claims it.")]
    pub service: Option<String>,
}
```

Core crates write `#[derive::orca_struct]`; plugins write `#[orca_struct]` from the toolkit prelude. The type carries exactly one attribute line for its derives, description and rename. By default it derives `Serialize`, `Deserialize`, `JsonSchema`, `Clone` and `Debug`, and gets `#[serde(rename_all = "camelCase")]`.

| Argument | Effect |
|---|---|
| `eq` | also derive `PartialEq`, `Eq` |
| `partial_eq` | also derive `PartialEq` only, for types holding floats; excludes `eq` |
| `ord` | also derive `PartialOrd`, `Ord`; requires `eq` |
| `hash` | also derive `Hash` |
| `copy` | also derive `Copy` |
| `default` | also derive `Default` |
| `verbatim` | adds no rename: fields and variants keep their Rust names; excludes `rename_all` |
| `rename_all = "<serde case>"` | `#[serde(rename_all = "...")]` in place of the camelCase default |
| `no_clone` / `no_debug` | drop the `Clone` / `Debug` derive |
| `serialize_only` / `deserialize_only` | derive only `Serialize` / only `Deserialize` |
| `no_schema` | drop the `JsonSchema` derive, for types whose fields have no schema; no `description` on the type, its fields or its variants |
| `args` | CLI type: `clap::Args` on a struct (plus `Default` unless `no_default`), `clap::ValueEnum` on an enum; descriptions become `--help`. An `args` struct also gets `#[serde(deny_unknown_fields)]`, unless a field is `flatten` (serde cannot combine the two) |
| `no_default` | with `args` on a struct, skip the `Default` derive |
| `description = "..."` | the type's JSON-schema description |
| `crate = ::path` | resolve serde/schemars/clap through `path` |

These are compile errors, each naming the fix:

- a `#[derive(...)]` listing a trait the macro derives or can derive: `Serialize`, `Deserialize`, `JsonSchema`, `Clone`, `Debug` (always derived), or `Copy`, `PartialEq`, `Eq`, `Hash`, `Default`, `PartialOrd`, `Ord`, `clap::Args`, `clap::ValueEnum` (use the matching argument). Other derives (`utoipa::ToSchema`, `thiserror::Error`) stay on their own `#[derive(...)]` line. The macro sees only the attributes after it, so `lint/data-derives.ts` (pre-push and `orca-lint`) refuses a covered derive on either side of `#[orca_struct]`;
- `description` or `rename_all` in a type-level `#[orca(...)]`, or a type-level `#[serde(rename_all = "...")]`: move it into `#[orca_struct(...)]`;
- `deny_unknown` on an `args` struct that already denies unknown fields.

Tool args decode strictly: an unknown key, including a snake_case spelling of a camelCase field, is refused with the field named and, when the camelCase spelling exists, `did you mean` it. The dispatcher strips the `dryRun` switch before decoding unless the args type declares it, and removes `peer` and an undeclared `systemId` while routing, so injected keys never reach a strict type.

`dryRun` is the one switch: absent or `false` applies the change, `true` previews it and changes nothing. Any other spelling (`dry_run`, `DRY_RUN`, `dry-run`, `DryRun`, …) is refused with code `args.switch_spelling`, the key as `field`, and a message naming `dryRun`, on strict, flatten and no-args types alike. Any spelling of `execute` is refused the same way with "`execute` was removed: changes apply by default; pass `dryRun: true` to preview", and `applyConfirmed`, the marker core adds when it applies a `core_planned` plugin verb, is refused from callers. `contract::plan::dry_run_requested` is the single check; every entry point runs it before routing: CLI, REST, MCP, plugin `tool.call`, peer-forwarded calls, plan replays and scheduled calls all pass through `dispatch`, and registered tools check again in `run_json`. The account and template_kind provider protocols carry the switch as `dryRun` and refuse other spellings through the same check. `#[orca_tool(core_planned)]`, on by default for a verb that is not read-shaped, means core answers its `dryRun` with a generic ExecutionPlan, and applying it lets the verb's own child calls apply.

A strict type read back from storage (a `config_store` row, a setting, a file) decodes through `wire::stored::decode`: a field the build no longer reads, or one a newer member wrote, is dropped with a warning instead of failing the read. Aliases still apply and a known field with a bad value is still refused.

`#[orca(...)]` on the type, a field or a variant carries the serde and schema attributes:

| Key | serde / schemars |
|---|---|
| `description = "..."` | `schemars(description)` (and clap help under `args`); fields and variants only |
| `optional` | `default, skip_serializing_if = "Option::is_none"` |
| `default`, `default = "fn"` | `default` |
| `skip_if_none`, `skip_if = "fn"` | `skip_serializing_if` |
| `rename`, `alias`, `with` | the same key |
| `rename_all` | the same key; variants only |
| `tag`, `content`, `untagged`, `transparent`, `flatten`, `skip` | the same key |
| `deny_unknown` | `deny_unknown_fields` |

serde attributes with no `#[orca]` key (`serialize_with`, `deserialize_with`, `other`, `skip_serializing`) stay as plain `#[serde(...)]`. Doc comments on these types are a compile error; use `description`.

The macro resolves serde and schemars through the first re-exporting dependency of the calling crate (`plugin-toolkit`, `macro-runtime`, then `utils`), so a crate does not list `serde` or `schemars` only to derive them.

## How the Patterns Compose

These patterns are not independent. Adding a new tool touches several at once:

1. **Macro dispatch** — write one `#[orca_tool]` function (pattern 4). That is the entire wiring for CLI, HTTP, and MCP.
2. **Registry** — if it reads or writes runtime state, go through the owning domain crate's tables over `orca.db` (pattern 6).
3. **Error handling** — `?` throughout, `.context()` for user-facing messages; the dispatch runtime turns your `Result` into the right per-surface response.

Each pattern is small and composable. Seeing them together gives you familiar structure to build on.
