# Toolkit capabilities

A native plugin links **no** `reqwest`, `rustls`, `tokio`, `futures`, or
`chrono`. Everything heavy lives host-side and is reached over a **capability**;
the plugin only sees the orca-owned type at the seam.

## Host capabilities

The daemon offers these to a plugin over the socket; the toolkit wraps each as a
plain Rust call; the plugin builds an orca `Request`, row or secret ref, never
the crate underneath.

| Capability | Reached via | Purpose |
|---|---|---|
| `http.request` | `plugin_toolkit::client::Client` | buffered HTTP |
| `http.stream` | `Client::stream` / `Client::events` | byte / SSE streams |
| `db.op` | `plugin_toolkit::runtime` (via `orca::object(table)!`) and `core_tables` | namespaced + core tables |
| `secret.op` | `PluginInstance::secret` for an [instance's secrets](#reading-an-instance-secret), `plugin_toolkit::secrets` for the plugin's own names; a plugin *provides* a backend (see [backends](backends.md)) | secret resolution |
| `agents.register` | `plugin_toolkit::agents::register` | contribute agents/hooks/skills |

### Namespace confinement

A plugin's capability calls are **confined to its own namespace**. The daemon
binds every session to the plugin's authoritative id (the install-dir filename,
validated against the handshake) and scopes `db.op`/`secret.op` to it:

- `db.op` may only touch the plugin's `plug__<id>__*` tables — the `namespace`
  field must equal the plugin's id. (Core tables use the empty-namespace
  convention below and are reached via `core_tables`.)
- `secret.op` may only touch secrets named `<id>` or `<id>.…`, secrets granted to
  the plugin, and the secrets of its own enabled instances. Build names with
  `plugin_toolkit::secrets::scoped_name` so `provider` == your plugin id.

A foreign namespace is refused (`projects/db/src/plugin_db_policy.rs`), so a
plugin cannot read or write another plugin's tables or secrets.

### Reading an instance secret

`PluginInstance::secret` is the only way to read a secret of an instance:

```rust
let password = instance.secret("password")?;
let token = instance.optional_secret("token")?;
```

`secret` returns a `Secret<String>` and fails when the instance has no such key.
`optional_secret` returns `None` for a missing key. Both take the key alone: the
plugin never sends a source or path, and never passes `instance.secrets` paths to
`plugin_toolkit::secrets`. orca looks the instance up by id, refuses it unless it
belongs to the plugin and is enabled, then reads the stored reference from its
source, or from that source's fallback when the source cannot be read. Vault
policies and secret holders apply as they do to every secret.

A reference to orca's own store (`source` is `local`, or is omitted where no
source is declared) has the path `<plugin>/<instance>/<field>` and reads the
named secret `<plugin>.<instance>.<field>`. Writing an instance whose local
reference names another plugin is refused.

Each failure is its own `plugin_toolkit::instances::InstanceSecretError`. All of
them name the instance and the key, and none carries the value:

| Error | Cause |
|---|---|
| `Missing` | the instance has no secret under that key |
| `Denied` | the instance is not the plugin's, is unknown or disabled, or a policy refuses the read; the audit log has the reason under the quoted ref |
| `SourceUnreadable` | no source of the reference returned a value |
| `OrcaTooOld` | this orca predates instance secrets; update it |

### Calling core (`tool.call`)

A plugin calls a core verb through `tool.call` **as the user who invoked it** —
never as itself. The target must be marked `tool_callable`, declared in the
plugin's `tool_calls`, and allowed for that user's role. A parent invocation that
runs under `dryRun` forces the child into `dryRun`, so a tool without
dry-run support refuses.

Every successful result is passed through `scrub::redact_result` before it
reaches the plugin (errors through `scrub_line`). One vocabulary, `is_sensitive_key`,
decides which names are secret, and one marker, `***`, replaces what it hides:

- Key rule: a string value under a sensitive key (`token`, `secret`, `password`,
  `passwd`, `pwd`, `passphrase`, `apiKey`, `credential`, `privateKey`, `authorization`,
  `bearer`, or the whole key `key`, `value`, `auth`, `pin`, `otp`, `cookie`, `salt`,
  `seed`, or the word `pass`, `pw`, `cred`, `creds`, `jwt`, `hmac` between `_.-`
  separators) is replaced, including strings nested in objects and arrays under it.
  Numbers, booleans, null, and the shape of arrays and objects are kept; names such
  as `hasKey`, `claims`, `author`, and `bypass` are not secret.
- URI rule: a string value that is a URI carrying userinfo, a webhook/ntfy URL, a
  URL with a token-like path segment or a secret-named query parameter, or a path
  under `/run/secrets/` or `/var/run/secrets/` is replaced whole.
- Text rule: every other string goes through `redact_text`, which rewrites only the
  secret span of `"key": "value"` pairs, `NAME=value` (quoted values and spaces
  around `=` included), `--flag value`, `key: value`, `Authorization` / `X-Api-Key` /
  `PVEAPIToken` headers, URI userinfo (`scheme://user:pass@host` and bare
  `user:pass@host`), webhook URLs, and well-known token shapes (GitHub `ghp_` and
  `github_pat_`, `sk-`, AWS `AKIA`/`ASIA`, Slack `xox*`, JWT `eyJ...`). PEM private
  key blocks are replaced line by line across lines.

Plugins reuse the same rules through `plugin_toolkit::scrub` (`is_sensitive_key`,
`is_secret_value`, `is_secret`, `redact_text`, `scrub_line`).

A plugin that serves only domain backends (for example a security scanner) declares
its set with `Plugin::tool_calls(&["workloads.list", ...])`; it applies to every
backend the plugin registers and is pinned at install like a tool's `tool_calls`.

The called tool sees the chain of plugins that led to it in `ctx.call_chain()`
(empty for a direct call), so it can return less to a plugin than to a direct
admin caller.

A security scanner reads the fleet tree through `GET /v1/workloads`. Guest package reads have no resource yet (see `docs/dev/api-cutover-gaps/README.md`).

## The prelude

The gateway is one import: `use plugin_toolkit::prelude::*;`. What it gives you:

| Item | Kind | What it does |
|---|---|---|
| `#[orca::tool]` | attr macro | a verb core calls ([plugin tools](registering-tools.md)) |
| `#[orca::tool(endpoint = make_client)]` | attr macro | sugar: args-struct + `#[orca::tool]` wrapper |
| `#[orca::object(table(...))]` | attr macro | stored rows + table ([config tables](endpoint-resource-crud.md)) |
| `#[orca::object]` / `#[orca::object(args)]` | attr macro | every data type: serde + schemars + `Clone` + `Debug`, camelCase; flags `eq`, `partial_eq`, `ord`, `hash`, `copy`, `default`, `verbatim`, `no_clone`, `no_debug`, `serialize_only`, `deserialize_only`, `no_schema`, `args`, `no_default`; `rename_all = "..."`, `description = "..."`; `args` structs deny unknown fields ([data types](../dev/02-patterns.md#8-data-types-orcaobject)) |
| `#[orca::object(error)]` | attr macro | error enum with `#[orca(display=…, from)]` |
| `#[orca::seam]` | attr macro | implement a core async trait with plain `async fn` |
| `ToolCtx`, `JsonAny` | types | the tool context + typed-JSON value |
| `Result`, `anyhow`, `bail`, `Context` | re-exports | the plugin error surface (`anyhow`) |
| `json!` | macro | ad-hoc JSON (test fixtures; real payloads are typed) |
| `Route`, `Routes`, `route::resolve_reachable` | types/fn | per-instance base-URL fallback |
| `lifecycle::{run, stdout_string, timestamp}` | fns | exec / backup-stamp boilerplate |
| `sha256_hex`, `tracing` | fns/macros | hashing, structured logging |
| `http`, `graphql`, `openapi`, `ApiClientBuilder` | modules | transport primitives |

[`../../projects/plugin-toolkit/src/prelude.rs`](../../projects/plugin-toolkit/src/prelude.rs)
is the only import a plugin source file needs.

### `#[orca::seam]`

Put it on a trait definition or an impl block and write plain `async fn`
methods. Each `async fn` becomes a method returning
`Pin<Box<dyn Future<Output = T> + Send + 'async_trait>>`, so the trait stays
`dyn`-compatible (`Arc<dyn StorageBackend>`). Non-async items are left as
written.

- Receivers: `&self`, `&mut self`, and by-value `self`.
- Elided references in parameters, including inside generic args
  (`Option<&str>`), get a fresh lifetime so the future can borrow across awaits.
  An explicit lifetime inside generic args (`Option<&'a str>`) is yours to
  declare.
- References in tuples, arrays, slices, `impl Trait<&T>`, or `dyn Trait<&T>`
  are not rewritten and fail with a missing-lifetime error.
- Method-level generics and `impl Trait` arguments are not supported.

### The serve loop (the `Plugin` builder, from the crate root)

`fn main()` is a short chain of seam facets on `plugin_toolkit::plugin::Plugin`
(`.service(..)`, `.storage(..)`, `.unit(..)`, ...) ending in `.serve()`:
[`../../projects/plugin-toolkit/src/plugin.rs`](../../projects/plugin-toolkit/src/plugin.rs).
See [Native plugin](native-plugin.md).

## HTTP (`client`)

```rust
use plugin_toolkit::client::{Client, Request};

let http = Client::new();
let resp = http.get("https://host/System/Info")?;          // buffered GET
let resp = http.post_json("https://host/Items", &body)?;   // buffered POST
let resp = http.send(&Request::new("PUT", url).json(&body)?)?;
if resp.is_success() { let v: MyType = resp.json()?; }

let mut bytes  = http.stream(&Request::new("GET", url))?;  // ByteStream (no host buffer)
let mut events = http.events(&Request::new("GET", sse_url))?; // EventStream (SSE)
```

`ByteStream::next_chunk()` / `EventStream::next_event()` are the orca equivalent of
draining reqwest's `bytes_stream()`, so a plugin never names `futures`'s
`StreamExt`. Source:
[`../../projects/plugin-toolkit/src/client.rs`](../../projects/plugin-toolkit/src/client.rs).

With the `http`, `graphql` and `openapi` features, `use plugin_toolkit::prelude::*;` puts `http::Client`,
`graphql::Client` and `openapi::parse_str` in scope. Reach transport through
these names, never `net::http`, `::graphql` or `::openapi` directly, so a
transport fix lands once for every plugin.

## Shared judgement (`scrub`, `capacity_trend`, `mount_audit`)

A plugin gathers facts; orca owns the verdict. The toolkit re-exports these so
every plugin applies the same rules:

- `plugin_toolkit::scrub` redacts against the one secret keyword list the
  daemon's log sink and the dry-run redactor use.
- `plugin_toolkit::capacity_trend` projects time-to-full from
  `(ts, used, total)` samples for any resource that fills (guest rootfs,
  LVM-thin pool, share).
- `plugin_toolkit::mount_audit` classifies mount risk. The plugin does the
  `stat`-and-compare on the node; orca decides whether an uncapped bind mount on
  the hypervisor root filesystem means a guest can fill the host.

## Shared helpers

One implementation of each lives in core; reach it through the toolkit rather
than copying it into a plugin.

| Need | Path | Notes |
|---|---|---|
| Redact known secret values | `plugin_toolkit::Scrubber`, `scrub::redact_values` | also catches JSON-escaped, base64 and percent-encoded forms |
| Redact a JSON-shaped value | `scrub::scrub_json(&T) -> Result<T, _>` | typed round trip; fails if a redacted field is not a string |
| Redact URL userinfo and secret query params | `scrub::redact_url(token)`, `scrub::redact_urls(text)`, `scrub::is_sensitive_param` | percent-decoded names, S3 presign params; `None` when nothing changed |
| Redact secret-backend references | `scrub::secret_refs(text, &SchemeSet)`, `Scrubber::with_secret_schemes(SchemeSet)` | a `<scheme>://…` reference is redacted up to whitespace or a quote. Schemes come from the registered secrets backends (`contract::secrets_backend::secret_ref_schemes`), and core names none of them. An empty `SchemeSet` redacts nothing, so a scrubber built without schemes leaves references in place |
| Comic filenames and issue numbers | `plugin_toolkit::media::filename::*`, `media::audit::{decimal, parse_number}` | |
| Strip terminal escapes | `plugin_toolkit::text::strip_ansi` | CSI sequences, OSC/DCS/APC/PM/SOS strings (ended by BEL or ESC `\`) and two-byte escapes |
| Atomic file replace | `plugin_toolkit::fs::write_atomic(path, bytes, mode)`, `atomic::{write, write_mkdir, write_json, write_mode_async}` | temp file, fsync, rename, fsync dir |
| Read without following symlinks | `plugin_toolkit::fs::read_regular_nofollow` | refuses non-regular files and a swap during open |
| Optional file | `plugin_toolkit::fs::read_to_string_opt` | missing file is `None` |
| Cross-process lock | `plugin_toolkit::fs::FileLock::{acquire, try_acquire}` | released on drop |
| Hashing | `plugin_toolkit::hash::{sha256, sha256_hex, sha256_file, hmac_sha256, hex_encode}` | |
| Path containment | `plugin_toolkit::path::{normalize_abs, under, under_any, contained_under, overlaps}` | lexical; `under` resolves `.`/`..` first |
| Shell words | `plugin_toolkit::shell::{quote, quote_double, split}` | `split` is POSIX quoting without expansion |
| INI / key=value config | `plugin_toolkit::ini::{parse, get, set_keys}` | section `""` is the part before any header; `Style::Spaced` or `Style::Quoted`. `set_keys` returns `Err(InvalidEntry)` for a section, key or value that would add or break a line (control characters, `=`/`[`/`;`/`#` in a key, `"` in a quoted value) |
| Version ordering | `plugin_toolkit::version::{compare, VersionScheme, semver_compare, dpkg_compare, rpm_compare, apk_compare, pep440_compare}` | `VersionScheme::for_ecosystem` maps OSV ecosystems |
| Polling | `plugin_toolkit::time::{poll_until, Deadline, Probe, Polled}` | |
| Root check | `plugin_toolkit::is_root` | effective uid |

## Long-lived child process (`process`)

Drive a line-oriented peer (e.g. a JSON-RPC subprocess) through
`plugin_toolkit::process::Command` — the plugin-facing surface is
`request` (correlated round-trip) / `notify` (fire-and-forget) / `kill` (also
killed on drop). Never name the runtime's process API.

## Core tables (`core_tables`)

A plugin's own data lives in namespaced tables. A fixed set of core tables is
reached through `plugin_toolkit::core_tables::*`, each only by the plugin
`projects/db/src/plugin_db_policy.rs` names as its owner (`mcp_servers`,
`mcp_tool_mappings`, `openapi_specs`, `plugin_credentials` for `mcp`, `plugins`
read-only; `ntfy_endpoints` for `ntfy`):

```rust
use plugin_toolkit::core_tables::{mcp_servers, plugins};
let servers = mcp_servers::list()?;   // enabled, sorted by name
mcp_servers::upsert(&server)?;
```

Same `db.op` capability sink as namespaced data, using the empty-namespace
convention (`""` + a literal core table name). The `DbOp` surface carries only
`List`/`Get`/`Upsert`/`Delete`; accessors filter and sort in Rust.

## Build-time client codegen (`build.rs`)

If the plugin wraps a documented HTTP / GraphQL API, generate a typed client from
its spec instead of hand-writing untyped calls:

```rust
fn main() {
    plugin_toolkit_build::openapi::generate_all("specs", "jellyfin_client");
    // or: plugin_toolkit_build::graphql::generate("schema", "queries");
}
```

`plugin-toolkit-build` rewrites generated crate paths to `::plugin_toolkit::*`,
so the plugin never depends on `progenitor` / `graphql_client_codegen`, and the
generated client issues requests through the `http.request` capability.

## Host directory roots

`plugin_toolkit::host_paths` validates host directories a plugin manages (stack
roots, discovery roots, data roots) the same way in every plugin:

- `validate_root(kind, root, allowed)` accepts `root` only when it is absolute,
  has no `.`/`..`, is an existing directory whose canonical path is the path as
  given (no symlinked component), and sits strictly inside one of `allowed`.
  `allowed_parents(extra)` is `DEFAULT_ALLOWED_PARENTS` (`/opt`, `/srv`,
  `/mnt`, `/home`, `/data`, `/media`) plus the plugin's own parents.
- `valid_roots(kind, roots, allowed)` re-checks stored roots on read, returning
  the ones that pass and the errors of the ones dropped.
- `canonical_in_roots(dir, roots)` is the canonical `dir` when it is a
  directory strictly inside one of `roots`.
