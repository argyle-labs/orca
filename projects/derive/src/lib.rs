//! `derive` — proc-macro crate. Paired with the `dispatch` runtime crate
//! (macro+runtime split forced by Rust's proc-macro crate restrictions, like
//! `serde-derive`+`serde`). Emits inventory entries at compile time that
//! `dispatch` walks at startup. Hosts `#[orca_tool]` and `#[derive(Replicated)]`.
//! NOT mesh-dispatch — peer calls live in `mesh`.
//!
//! `#[orca_tool]` proc-macro — proof-of-shape entry point.
//!
//! Annotate an async function with the standard tool signature and the macro
//! emits the four-surface scaffolding inline next to the body:
//!
//! Emits (in the same crate as the function):
//!   - `pub struct HostInfo;` (ZST keyed off the camelcased fn name)
//!   - `#[async_trait] impl OrcaTool for HostInfo` — thunk that calls the
//!     annotated fn.
//!   - `impl OrcaOp for HostInfo` (always — every annotated tool participates
//!     in the unified domain/verb namespace).
//!   - `inventory::submit!` into the `ToolRegistration` slice exposed by
//!     `orca-dispatch` so the dispatchers pick it up at startup without any
//!     central enrollment list.
//!   - An `OpenApiToolRegistration` inventory entry — the spec endpoint hoists
//!     every tool path automatically (see `orca-dispatch::openapi`).
//!
//! Scope: this slice only supports the canonical `async fn name(args: T,
//! ctx: &ToolCtx) -> Result<O>` form. Named-parameter expansion can be added
//! later by destructuring `args` inside the thunk.
//!
//! Scope note: this proc-macro emits paths into `orca-contract` (cold
//! types + trait anchors) and `orca-dispatch` (runtime). It never refers
//! back to the prior `orca-tool` crate, which has been dissolved into
//! those two.

#[cfg(not(test))]
use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
#[cfg(not(test))]
use syn::parse_macro_input;
#[cfg(not(test))]
use syn::{Data, DeriveInput, Fields};
use syn::{
    Expr, ExprLit, FnArg, Ident, ItemFn, Lit, LitStr, MetaNameValue, Pat, PatType, ReturnType,
    Token, Type,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
};

#[cfg(not(test))]
mod endpoint_resource;
#[cfg(not(test))]
mod endpoint_resource_attr;
mod endpoint_tool;
mod orca_async;
#[cfg(not(test))]
mod plugin_error;
#[cfg(not(test))]
mod plugin_struct;
mod snake_aliases;

/// `#[orca_async]` — orca's native sugar for async traits.
///
/// The one attribute a plugin (or core) writes to make an async trait or impl
/// `dyn`-compatible: annotate it, write plain `async fn` methods, and orca owns
/// the boxing, pinning, lifetimes, and runtime behind it. Used on the core
/// domain traits (`StorageBackend`, `RuntimeAdapter`, notifications `Backend`,
/// …) and every plugin's impl of them.
///
/// ```text
/// #[orca_async]
/// pub trait StorageBackend: Send + Sync {
///     async fn mount(&self, id: &str) -> Result<MountOutcome, StorageError>;
/// }
///
/// #[orca_async]
/// impl StorageBackend for NfsBackend {
///     async fn mount(&self, id: &str) -> Result<MountOutcome, StorageError> { /* just await */ }
/// }
/// ```
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn orca_async(_attr: TokenStream, item: TokenStream) -> TokenStream {
    orca_async::expand(item.into()).into()
}

/// `#[endpoint_tool(domain = "...", verb = "...")]` — sugar for the ubiquitous
/// "resolve a registered endpoint's client, call it, return the result" tool.
///
/// The author writes only the endpoint call; the macro generates the args
/// struct (endpoint name + the fn's remaining params) and the `#[orca_tool]`
/// wrapper that resolves the client (via an in-scope `make_client`, or
/// `resolve = <path>`) and runs the body. See `endpoint_tool.rs`.
///
/// ```text
/// #[endpoint_tool(domain = "home-assistant", verb = "entities")]
/// async fn ha_entities(client: Client, #[arg(long)] domain: Option<String>) -> Result<JsonAny> {
///     Ok(client.entity_list(domain.as_deref()).await?.into())
/// }
/// ```
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn endpoint_tool(attr: TokenStream, item: TokenStream) -> TokenStream {
    endpoint_tool::expand(attr.into(), item.into()).into()
}

/// `#[endpoint_resource(plugin = "...")]` — annotate a struct to generate the
/// full 5-verb endpoint-registry surface with zero SQL in the plugin.
///
/// ```text
/// #[endpoint_resource(plugin = "ntfy")]
/// pub struct NtfyEndpoint {
///     pub name: String,
///     pub base_url: String,
///     pub topic: String,
///     #[secret]
///     pub token: Option<String>,
///     pub enabled: bool,
/// }
/// ```
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn endpoint_resource(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = parse_macro_input!(attr as endpoint_resource_attr::EndpointResourceAttr);
    let item = parse_macro_input!(item as syn::ItemStruct);
    match endpoint_resource_attr::expand(attr, item) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// `#[snake_aliases]` — on a `rename_all = "camelCase"` struct (or an enum with
/// `rename_all_fields = "camelCase"`), also accept every multi-word field's
/// snake_case spelling on decode. Place it ABOVE
/// `#[derive(...)]`. See `snake_aliases.rs`.
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn snake_aliases(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as syn::DeriveInput);
    snake_aliases::expand(item, snake_aliases::Case::Snake).into()
}

/// `#[camel_aliases]` — on a type whose wire form stays snake_case for one
/// more release, also accept every multi-word field's camelCase spelling.
/// Place it ABOVE `#[derive(...)]`. See `snake_aliases.rs`.
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn camel_aliases(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as syn::DeriveInput);
    snake_aliases::expand(item, snake_aliases::Case::Camel).into()
}

/// `#[orca_struct]` — inject the standard plugin-author derive set with
/// crate paths anchored to `#crate_path::*`, so plugins do not need
/// direct deps on serde/schemars/clap. Field-level tuning rides on
/// `#[orca(rename_all = ..., skip_if_none, ...)]`. See `plugin_struct.rs`.
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn orca_struct(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = parse_macro_input!(attr as plugin_struct::PluginStructAttr);
    let item = parse_macro_input!(item as syn::DeriveInput);
    plugin_struct::expand(attr, item).into()
}

/// `#[orca_error]` — the orca-native error abstraction. Applied to an enum
/// whose variants carry `#[orca(display = "...")]` (and optional
/// `#[orca(from)]`), it emits `Display` + `std::error::Error` (+ `From`)
/// without the plugin ever naming `thiserror`. See `plugin_error.rs`.
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn orca_error(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as syn::DeriveInput);
    plugin_error::expand(item).into()
}

/// DEPRECATED alias for [`orca_struct`]. Kept for ONE release so external
/// plugin repos can migrate `#[plugin_struct]` → `#[orca_struct]` on their own
/// cadence; removed in the following release. Every use emits a LOUD build-time
/// deprecation warning (see [`deprecation_shim`]) so downstream plugin builds
/// are told to update now. The `#[plugin(...)]` field attribute is likewise
/// deprecated in favor of `#[orca(...)]`.
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn plugin_struct(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = parse_macro_input!(attr as plugin_struct::PluginStructAttr);
    let item = parse_macro_input!(item as syn::DeriveInput);
    let span = item.ident.span();
    let mut out = plugin_struct::expand(attr, item);
    out.extend(deprecation_shim(
        span,
        "`#[plugin_struct]` is deprecated — rename it to `#[orca_struct]` (and any `#[plugin(...)]` field attributes to `#[orca(...)]`) as soon as possible as this will go away in a near-term release.",
    ));
    out.into()
}

/// DEPRECATED alias for [`orca_error`]. Kept for ONE release; see
/// [`plugin_struct`] for the migration window. Emits the same loud warning.
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn plugin_error(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as syn::DeriveInput);
    let span = item.ident.span();
    let mut out = plugin_error::expand(item);
    out.extend(deprecation_shim(
        span,
        "`#[plugin_error]` is deprecated — rename it to `#[orca_error]` (and any `#[plugin(...)]` variant attributes to `#[orca(...)]`) as soon as possible as this will go away in a near-term release.",
    ));
    out.into()
}

/// Build tokens that make rustc emit a LOUD build-time deprecation warning at
/// `span` (the caller's macro/attribute site). It defines a `#[deprecated]`
/// unit struct and immediately constructs it inside an anonymous `const _`
/// item, so the `deprecated` lint fires on every build that still uses the old
/// `plugin_*` spelling — forcing downstream plugins to migrate before the alias
/// is removed. Emitted into the plugin's own crate, so the warning shows up in
/// the plugin author's build, not ours.
// Under `cfg(test)` the `#[cfg(not(test))]` proc-macro entry points that use
// this are compiled out, so the crate's own unit tests would flag it dead.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn deprecation_shim(span: Span, note: &str) -> TokenStream2 {
    quote::quote_spanned! {span=>
        const _: () = {
            #[deprecated(note = #note)]
            struct OrcaDeprecatedNaming;
            let _ = OrcaDeprecatedNaming;
        };
    }
}

/// Parsed contents of `#[orca_tool(domain = "...", verb = "...", cli = ident)]`.
struct ToolAttr {
    domain: LitStr,
    verb: LitStr,
    cli_mode: Option<Ident>,
    /// Whether this tool is callable by paired systems via `mesh/exec`.
    /// **Default: true.** Set `local_only = true` (or `remote_ok = false`)
    /// for tools that genuinely can't run remotely — e.g. bootstrap, daemon
    /// install/uninstall, package build. The dispatcher additionally requires
    /// admin auth on every remote invocation regardless of this flag.
    remote_ok: bool,
    /// Opt-in: `#[orca_tool(..., refresh_runtime = true)]` schedules a
    /// best-effort `RemoteExec::refresh_peer_runtime(peer)` after a successful
    /// peer dispatch. Use for tools whose success mutates the peer's reported
    /// runtime snapshot (version, channel, mode) — `system.update` is the
    /// canonical case. Default off so secret/config writes don't pay for it.
    /// Meaningless on `local_only` tools (compile-time rejected).
    refresh_runtime: bool,
    data_mutation: Option<bool>,
    /// `#[orca_tool(..., execute_gated = true)]` lets this verb be previewed:
    /// it executes by default, and with `dryRun: true` returns an
    /// `ExecutionPlan` and changes nothing. Enforced centrally in
    /// `dispatch::erased`, so the verb body needs no flag of its own. Set on
    /// every verb that applies changes. Default off.
    execute_gated: Option<bool>,
    /// `#[orca_tool(..., dry_run_aware = true)]`: an ungated verb whose body
    /// honours `ToolCtx::dry_run()`. Without it, `dryRun` on an ungated verb
    /// is refused. Default off.
    dry_run_aware: bool,
    /// `#[orca_tool(..., dry_run_neutralize = path::to::fn)]`: a
    /// `fn(&mut Args)` that clears the verb's own apply opt-ins before a dry
    /// run is forwarded to a peer, so a peer that ignores `dryRun` probes.
    dry_run_neutralize: Option<syn::Path>,
    /// `#[orca_tool(..., reaches = ["op", ...])]`: the api-surface ops the
    /// body may drive through `api.call`. Non-empty, unique names.
    reaches: Vec<LitStr>,
    tool_calls: Vec<LitStr>,
    tool_callable: bool,
    remote_admin: bool,
    /// Minimum role required to invoke this tool via authenticated surfaces.
    /// `"any"` (default) means any authenticated identity passes; `"admin"`
    /// requires `AuthIdentity::role == "admin"`. Set via
    /// `#[orca_tool(..., role = "admin")]`.
    role: Option<LitStr>,
    /// `#[orca_tool(..., second_factor = true)]`. Independent of `role`.
    second_factor: bool,
    /// `#[orca_tool(..., id = "<uuidv7>")]`: the tool's stable id, minted once
    /// and committed so every member reports the same one.
    id: Option<LitStr>,
    /// `#[orca_tool(..., risk = "low|medium|high")]`. Absent derives from the
    /// verb shape (read = low, else medium); `high` is only ever explicit.
    risk: Option<&'static str>,
    /// Short human-friendly title shown in the API reference left nav
    title: Option<LitStr>,
    description: LitStr,
    /// Crate path the macro emits against. Defaults to `::plugin_toolkit`
    /// (plugin-author surface). Domain crates that live underneath
    /// `plugin-toolkit` (and therefore can't depend on it without a Cargo
    /// cycle) pass `crate = ::macro_runtime` to anchor emissions against
    /// the lower-level macro-runtime crate, which re-exports the same set
    /// of macro-target dependencies.
    crate_path: syn::Path,
}

impl Parse for ToolAttr {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let items = Punctuated::<MetaNameValue, Token![,]>::parse_terminated(input)?;
        let mut domain = None;
        let mut verb = None;
        let mut cli_mode = None;
        let mut remote_ok = true;
        let mut refresh_runtime = false;
        let mut data_mutation: Option<bool> = None;
        let mut execute_gated: Option<bool> = None;
        let mut dry_run_aware = false;
        let mut dry_run_neutralize: Option<syn::Path> = None;
        let mut reaches: Vec<LitStr> = Vec::new();
        let mut tool_calls: Vec<LitStr> = Vec::new();
        let mut tool_callable = false;
        let mut remote_admin = false;
        let mut role: Option<LitStr> = None;
        let mut second_factor = false;
        let mut id: Option<LitStr> = None;
        let mut risk: Option<&'static str> = None;
        let mut title: Option<LitStr> = None;
        let mut description: Option<LitStr> = None;
        let mut crate_path: Option<syn::Path> = None;
        for nv in items {
            let key = nv
                .path
                .get_ident()
                .ok_or_else(|| syn::Error::new_spanned(&nv.path, "expected ident"))?
                .to_string();
            match key.as_str() {
                "domain" => {
                    let d = lit_str(&nv.value)?;
                    // An empty domain used to compose a BARE top-level tool name,
                    // minting a phantom top-level REST route / MCP tool / OpenAPI
                    // tag for a single operation. Reject it at compile time so the
                    // escape hatch cannot be reopened. Top-level CLI ergonomics
                    // belong in `dispatch::cli::CLI_ALIASES`, which generates no
                    // tool, endpoint or tag.
                    if d.value().trim().is_empty() {
                        return Err(syn::Error::new_spanned(
                            &d,
                            "`domain` must not be empty — every tool belongs to a \
                             domain. For a top-level CLI verb, add a \
                             `dispatch::cli::CLI_ALIASES` entry instead; an empty \
                             domain would mint a phantom top-level endpoint and \
                             OpenAPI tag.",
                        ));
                    }
                    domain = Some(d);
                }
                "verb" => verb = Some(lit_str(&nv.value)?),
                "remote_ok" => {
                    remote_ok = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "remote_ok expects a bool literal",
                            ));
                        }
                    };
                }
                "local_only" => {
                    // Inverse opt-out for the remote_ok=true default. Reads
                    // more naturally at the call site for tools that genuinely
                    // can't run remotely (bootstrap, daemon install, etc.).
                    let v = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "local_only expects a bool literal",
                            ));
                        }
                    };
                    if v {
                        remote_ok = false;
                    }
                }
                "refresh_runtime" => {
                    refresh_runtime = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "refresh_runtime expects a bool literal",
                            ));
                        }
                    };
                }
                "data_mutation" => {
                    data_mutation = Some(match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "data_mutation expects a bool literal",
                            ));
                        }
                    });
                }
                "execute_gated" => {
                    execute_gated = Some(match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "execute_gated expects a bool literal",
                            ));
                        }
                    });
                }
                "dry_run_aware" => {
                    dry_run_aware = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "dry_run_aware expects a bool literal",
                            ));
                        }
                    };
                }
                "dry_run_neutralize" => {
                    dry_run_neutralize = Some(parse_path(&nv.value)?);
                }
                "reaches" => {
                    let Expr::Array(arr) = &nv.value else {
                        return Err(syn::Error::new_spanned(
                            &nv.value,
                            "reaches expects an array of string literals",
                        ));
                    };
                    for e in &arr.elems {
                        let s = lit_str(e)?;
                        if s.value().trim().is_empty() {
                            return Err(syn::Error::new_spanned(
                                &s,
                                "reaches entries must not be empty",
                            ));
                        }
                        if reaches.iter().any(|r| r.value() == s.value()) {
                            return Err(syn::Error::new_spanned(
                                &s,
                                format!("duplicate reaches entry {:?}", s.value()),
                            ));
                        }
                        reaches.push(s);
                    }
                }
                "tool_callable" => {
                    tool_callable = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "tool_callable expects a bool literal",
                            ));
                        }
                    };
                }
                "remote_admin" => {
                    remote_admin = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "remote_admin expects a bool literal",
                            ));
                        }
                    };
                }
                "tool_calls" => {
                    let Expr::Array(arr) = &nv.value else {
                        return Err(syn::Error::new_spanned(
                            &nv.value,
                            "tool_calls expects an array of string literals",
                        ));
                    };
                    for e in &arr.elems {
                        let s = lit_str(e)?;
                        let v = s.value();
                        let stem = v.strip_suffix(".*").unwrap_or(&v);
                        if stem.trim().is_empty() || stem.contains('*') {
                            return Err(syn::Error::new_spanned(
                                &s,
                                "tool_calls entries are tool names or `prefix.*` globs",
                            ));
                        }
                        if tool_calls.iter().any(|r| r.value() == v) {
                            return Err(syn::Error::new_spanned(
                                &s,
                                format!("duplicate tool_calls entry {v:?}"),
                            ));
                        }
                        tool_calls.push(s);
                    }
                }
                "role" => {
                    let s = lit_str(&nv.value)?;
                    match s.value().as_str() {
                        "any" | "read" | "admin" | "super-admin" => {}
                        other => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                format!(
                                    "role must be \"any\", \"read\", \"admin\", or \"super-admin\", got {other:?}"
                                ),
                            ));
                        }
                    }
                    role = Some(s);
                }
                "second_factor" => {
                    second_factor = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "second_factor expects a bool literal",
                            ));
                        }
                    };
                }
                "id" => {
                    let s = lit_str(&nv.value)?;
                    if !is_canonical_uuidv7(&s.value()) {
                        return Err(syn::Error::new_spanned(
                            &s,
                            format!(
                                "id must be a lowercase canonical UUIDv7, got {:?}",
                                s.value()
                            ),
                        ));
                    }
                    id = Some(s);
                }
                "risk" => {
                    let lit = lit_str(&nv.value)?;
                    risk = Some(match lit.value().as_str() {
                        "low" => "Low",
                        "medium" => "Medium",
                        "high" => "High",
                        other => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                format!(
                                    "risk must be \"low\", \"medium\", or \"high\", got {other:?}"
                                ),
                            ));
                        }
                    });
                }
                "title" => {
                    title = Some(lit_str(&nv.value)?);
                }
                "description" => {
                    if description.is_some() {
                        return Err(syn::Error::new_spanned(&nv.path, "duplicate `description`"));
                    }
                    let d = lit_str(&nv.value)?;
                    if d.value().trim().is_empty() {
                        return Err(syn::Error::new_spanned(
                            &nv.value,
                            "`description` must not be empty",
                        ));
                    }
                    description = Some(d);
                }
                "crate" => {
                    crate_path = Some(parse_path(&nv.value)?);
                }
                "cli" => {
                    // accept either an ident (cli = manual) or a string ("manual")
                    cli_mode = Some(match &nv.value {
                        Expr::Path(p) => p
                            .path
                            .get_ident()
                            .ok_or_else(|| syn::Error::new_spanned(&nv.value, "expected ident"))?
                            .clone(),
                        Expr::Lit(ExprLit {
                            lit: Lit::Str(s), ..
                        }) => Ident::new(&s.value(), s.span()),
                        _ => return Err(syn::Error::new_spanned(&nv.value, "expected ident")),
                    });
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        &nv.path,
                        format!("unknown key: {other}"),
                    ));
                }
            }
        }
        if remote_ok && role.as_ref().is_some_and(|r| r.value() == "super-admin") {
            return Err(syn::Error::new(
                Span::call_site(),
                "role = \"super-admin\" requires local_only = true",
            ));
        }
        Ok(Self {
            domain: domain
                .ok_or_else(|| syn::Error::new(Span::call_site(), "missing `domain = \"…\"`"))?,
            verb: verb
                .ok_or_else(|| syn::Error::new(Span::call_site(), "missing `verb = \"…\"`"))?,
            cli_mode,
            remote_ok,
            refresh_runtime,
            data_mutation,
            execute_gated,
            dry_run_aware,
            dry_run_neutralize,
            reaches,
            tool_calls,
            tool_callable,
            remote_admin,
            role,
            second_factor,
            id,
            risk,
            title,
            description: description.ok_or_else(|| {
                syn::Error::new(Span::call_site(), "missing `description = \"…\"`")
            })?,
            crate_path: crate_path.unwrap_or_else(|| syn::parse_quote!(::plugin_toolkit)),
        })
    }
}

pub(crate) fn derived_tool_id(tool: &str) -> String {
    let hash = |seed: u64| {
        tool.bytes().fold(seed, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    };
    let hi = hash(0xcbf2_9ce4_8422_2325);
    let lo = hash(0x6c62_272e_07bb_0142);
    let hi = (hi & !0xf000) | 0x7000;
    let lo = (lo & !(0b11 << 62)) | (0b10 << 62);
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        hi >> 32,
        (hi >> 16) & 0xffff,
        hi & 0xffff,
        lo >> 48,
        lo & 0xffff_ffff_ffff
    )
}

fn is_canonical_uuidv7(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => matches!(c, b'0'..=b'9' | b'a'..=b'f'),
        })
        && b[14] == b'7'
        && matches!(b[19], b'8' | b'9' | b'a' | b'b')
}

fn lit_str(expr: &Expr) -> syn::Result<LitStr> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Str(s), ..
        }) => Ok(s.clone()),
        _ => Err(syn::Error::new_spanned(expr, "expected string literal")),
    }
}

/// Parse a path-valued attribute value like `crate = ::plugin_toolkit`.
/// The expression form accepted is `syn::Expr::Path` — anything else (string
/// literals, integers, calls) is rejected with a clear message.
fn parse_path(expr: &Expr) -> syn::Result<syn::Path> {
    match expr {
        Expr::Path(p) => Ok(p.path.clone()),
        _ => Err(syn::Error::new_spanned(
            expr,
            "expected a path (e.g. `::plugin_toolkit` or `::macro_runtime`)",
        )),
    }
}

// The proc_macro_attribute entry is a thin trampoline into `expand_to_tokens`
// — it parses TokenStreams that only exist during downstream compilation, so
// unit tests can't drive it. Gating it on `not(test)` keeps it instrumented
// by the production build (where it's the only public surface) and out of
// the test build's coverage denominator. Tests cover `expand_to_tokens`
// directly.
#[cfg(not(test))]
#[proc_macro_attribute]
pub fn orca_tool(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = parse_macro_input!(attr as ToolAttr);
    let item = parse_macro_input!(item as ItemFn);
    expand_to_tokens(attr, item).into()
}

/// Wrapper around `expand` that flattens `Result` into a single `TokenStream2`,
/// turning errors into compile_error invocations. Pulled out so the
/// error-flattening branch is testable — the `#[proc_macro_attribute]` entry
/// above is unreachable from unit tests.
fn expand_to_tokens(attr: ToolAttr, item: ItemFn) -> TokenStream2 {
    match expand(attr, item) {
        Ok(ts) => ts,
        Err(e) => e.to_compile_error(),
    }
}

/// `#[derive(Replicated)]` — opt a row struct into mesh replication.
///
/// ```text
/// #[derive(Serialize, Deserialize, Replicated)]
/// #[replicate(table = "users", lww = "updated_at")]   // pk defaults to "id"
/// pub struct ReplicaUser { pub id: String, /* … one field per column … */ }
/// ```
///
/// Generates `export`/`merge` fns over the named struct fields (each field maps
/// 1:1 to a column of `table`, in declaration order) and submits a
/// `#crate_path::db_types::ReplicatedRegistration` into the inventory slice the mesh
/// engine walks. Merge is last-write-wins on the `lww` column, keyed by `pk`.
#[cfg(not(test))]
#[proc_macro_derive(Replicated, attributes(replicate))]
pub fn derive_replicated(item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as DeriveInput);
    expand_replicated_to_tokens(input).into()
}

#[cfg(not(test))]
fn expand_replicated_to_tokens(input: DeriveInput) -> TokenStream2 {
    match expand_replicated(input) {
        Ok(ts) => ts,
        Err(e) => e.to_compile_error(),
    }
}

/// Parsed `#[replicate(table = "...", lww = "...", pk = "...", unique = "...")]`.
#[cfg(not(test))]
struct ReplicateAttr {
    table: String,
    lww: String,
    pk: String,
    /// Optional secondary UNIQUE column that acts as a NATURAL identity key
    /// (e.g. `users.username_lower`). The mesh assigns each row a host-local
    /// primary key at bootstrap, so two hosts can hold the SAME logical entity
    /// under DIFFERENT `pk` values but identical `unique` values. Without this,
    /// merging the peer's row does a plain INSERT that trips the secondary
    /// UNIQUE constraint on every tick (the users-merge flood). When set, the
    /// merge treats a `unique` collision as a last-write-wins UPDATE of the
    /// EXISTING local row, PRESERVING the local `pk` (so FK references stay
    /// intact) — the interim step until canonical uuidv7 identity converges
    /// the ids fleet-wide.
    unique: Option<String>,
    protected: Vec<String>,
    peer_delete: Option<syn::Path>,
    /// `fn(&Connection, &Self) -> bool`; a peer row it rejects is dropped.
    verify: Option<syn::Path>,
    /// Peers may add rows but never change or delete an existing one.
    immutable: bool,
    /// Crate path the macro emits against. Defaults to `::plugin_toolkit`;
    /// domain crates pass `crate = ::macro_runtime` to anchor against the
    /// lower-level macro-runtime crate (breaks the Cargo cycle that would
    /// otherwise exist if a domain crate hosted under `plugin-toolkit` tried
    /// to depend on `plugin-toolkit`).
    crate_path: syn::Path,
}

#[cfg(not(test))]
fn parse_replicate_attr(attrs: &[syn::Attribute]) -> syn::Result<ReplicateAttr> {
    let attr = attrs
        .iter()
        .find(|a| a.path().is_ident("replicate"))
        .ok_or_else(|| {
            syn::Error::new(
                Span::call_site(),
                "#[derive(Replicated)] requires a #[replicate(table = \"...\", lww = \"...\")] attribute",
            )
        })?;
    let items = attr.parse_args_with(Punctuated::<MetaNameValue, Token![,]>::parse_terminated)?;
    let mut table = None;
    let mut lww = None;
    let mut pk = None;
    let mut unique = None;
    let mut protected = Vec::new();
    let mut crate_path: Option<syn::Path> = None;
    let mut peer_delete = None;
    let mut verify = None;
    let mut immutable = false;
    for nv in items {
        let key = nv
            .path
            .get_ident()
            .map(|i| i.to_string())
            .unwrap_or_default();
        if key == "crate" {
            crate_path = Some(parse_path(&nv.value)?);
            continue;
        }
        if key == "peer_delete" {
            peer_delete = Some(parse_path(&nv.value)?);
            continue;
        }
        if key == "verify" {
            verify = Some(parse_path(&nv.value)?);
            continue;
        }
        let val = match &nv.value {
            Expr::Lit(ExprLit {
                lit: Lit::Str(s), ..
            }) => s.value(),
            _ => {
                return Err(syn::Error::new_spanned(
                    &nv.value,
                    "expected a string literal",
                ));
            }
        };
        match key.as_str() {
            "table" => table = Some(val),
            "lww" => lww = Some(val),
            "pk" => pk = Some(val),
            "unique" => unique = Some(val),
            "immutable" => immutable = val == "true",
            "peer_writable" => {
                protected = val
                    .split(',')
                    .map(|f| f.trim().to_string())
                    .filter(|f| !f.is_empty())
                    .collect();
            }
            other => {
                return Err(syn::Error::new_spanned(
                    &nv.path,
                    format!("unknown #[replicate] key '{other}'"),
                ));
            }
        }
    }
    Ok(ReplicateAttr {
        table: table
            .ok_or_else(|| syn::Error::new(Span::call_site(), "#[replicate] requires `table`"))?,
        lww: lww
            .ok_or_else(|| syn::Error::new(Span::call_site(), "#[replicate] requires `lww`"))?,
        pk: pk.unwrap_or_else(|| "id".to_string()),
        unique,
        protected,
        peer_delete,
        verify,
        immutable,
        crate_path: crate_path.unwrap_or_else(|| syn::parse_quote!(::plugin_toolkit)),
    })
}

#[cfg(not(test))]
fn expand_replicated(input: DeriveInput) -> syn::Result<TokenStream2> {
    let mut cfg = parse_replicate_attr(&input.attrs)?;
    let crate_path = &cfg.crate_path;
    let ty = &input.ident;

    let named = match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(n) => &n.named,
            _ => {
                return Err(syn::Error::new_spanned(
                    ty,
                    "#[derive(Replicated)] requires a struct with named fields",
                ));
            }
        },
        _ => {
            return Err(syn::Error::new_spanned(
                ty,
                "#[derive(Replicated)] can only be applied to structs",
            ));
        }
    };

    let field_idents: Vec<&Ident> = named
        .iter()
        .map(|f| f.ident.as_ref().expect("named field"))
        .collect();
    let field_names: Vec<String> = field_idents.iter().map(|i| i.to_string()).collect();

    if !field_names.contains(&cfg.pk) {
        return Err(syn::Error::new_spanned(
            ty,
            format!("#[replicate] pk '{}' is not a field of the struct", cfg.pk),
        ));
    }
    if !field_names.contains(&cfg.lww) {
        return Err(syn::Error::new_spanned(
            ty,
            format!(
                "#[replicate] lww '{}' is not a field of the struct",
                cfg.lww
            ),
        ));
    }
    if let Some(u) = &cfg.unique
        && !field_names.contains(u)
    {
        return Err(syn::Error::new_spanned(
            ty,
            format!("#[replicate] unique '{u}' is not a field of the struct"),
        ));
    }

    for p in &cfg.protected {
        if !field_names.contains(p) {
            return Err(syn::Error::new_spanned(
                ty,
                format!("#[replicate] peer_writable '{p}' is not a field of the struct"),
            ));
        }
    }
    cfg.protected = if cfg.immutable {
        Vec::new()
    } else {
        field_names
            .iter()
            .filter(|f| **f != cfg.pk && **f != cfg.lww && !cfg.protected.contains(f))
            .cloned()
            .collect()
    };

    let table = &cfg.table;
    let pk = &cfg.pk;
    let lww_ident = Ident::new(&cfg.lww, Span::call_site());
    let pk_ident = Ident::new(&cfg.pk, Span::call_site());

    // SELECT col0, col1, … FROM table ORDER BY pk ASC
    let columns_csv = field_names.join(", ");
    let select_sql = format!("SELECT {columns_csv} FROM {table} ORDER BY {pk} ASC");

    // Row construction in the query_map closure: Self { f0: r.get(0)?, … }.
    let get_indices: Vec<syn::Index> = (0..field_idents.len()).map(syn::Index::from).collect();

    // INSERT … VALUES (?1, …) ON CONFLICT(pk) DO UPDATE SET <non-pk cols>.
    let placeholders = (1..=field_idents.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let update_set = field_names
        .iter()
        .filter(|f| **f != cfg.pk)
        .map(|f| format!("{f} = excluded.{f}"))
        .collect::<Vec<_>>()
        .join(", ");
    // When a NATURAL `unique` key is declared, a peer's row may collide on that
    // column while carrying a DIFFERENT pk (each host mints its own pk at
    // bootstrap). Add a second ON CONFLICT clause so the collision resolves as
    // an UPDATE of the existing local row rather than a fatal INSERT. On the
    // unique-conflict path we PRESERVE the local pk (never SET it) so FK
    // references stay intact, and we don't touch the unique column itself.
    let conflict_clause = match &cfg.unique {
        None if cfg.immutable => format!("ON CONFLICT({pk}) DO NOTHING"),
        None => format!("ON CONFLICT({pk}) DO UPDATE SET {update_set}"),
        Some(unique) => {
            let update_set_unique = field_names
                .iter()
                .filter(|f| **f != cfg.pk && **f != *unique)
                .map(|f| format!("{f} = excluded.{f}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "ON CONFLICT({pk}) DO UPDATE SET {update_set} \
                 ON CONFLICT({unique}) DO UPDATE SET {update_set_unique}"
            )
        }
    };
    let insert_sql =
        format!("INSERT INTO {table} ({columns_csv}) VALUES ({placeholders}) {conflict_clause}");
    // Last-write-wins guard. Without `unique`, look up the local row by pk.
    // With `unique`, the incoming row may match a local row by EITHER pk or the
    // natural key (they can be different rows), so consider both and keep the
    // newest local `lww` — never regress fresher local data.
    let (lww_select_sql, lww_lookup_params) = match &cfg.unique {
        None => (
            format!("SELECT {} FROM {table} WHERE {pk} = ?1", cfg.lww),
            {
                let pk_ident = Ident::new(&cfg.pk, Span::call_site());
                quote! { #crate_path::rusqlite::params![row.#pk_ident] }
            },
        ),
        Some(unique) => (
            format!(
                "SELECT {} FROM {table} WHERE {pk} = ?1 OR {unique} = ?2 \
                 ORDER BY {} DESC LIMIT 1",
                cfg.lww, cfg.lww
            ),
            {
                let pk_ident = Ident::new(&cfg.pk, Span::call_site());
                let unique_ident = Ident::new(unique, Span::call_site());
                quote! { #crate_path::rusqlite::params![row.#pk_ident, row.#unique_ident] }
            },
        ),
    };

    let poison_guard = match &cfg.unique {
        None => quote! {},
        Some(unique) => {
            let count_sql =
                format!("SELECT COUNT(*) FROM {table} WHERE {pk} = ?1 OR {unique} = ?2");
            quote! {
                let matches: i64 = conn.query_row(#count_sql, #lww_lookup_params, |r| r.get(0))?;
                if matches > 1 {
                    #crate_path::replicate_table::audit_reject(
                        #table,
                        &row.#pk_ident,
                        "pk and unique key match different rows",
                    );
                    continue;
                }
            }
        }
    };
    let key_literals: Vec<&String> = ::std::iter::once(&cfg.pk)
        .chain(cfg.unique.as_ref())
        .collect();
    let peer_delete = if let Some(pred) = &cfg.peer_delete {
        quote! { ::std::option::Option::Some(#pred) }
    } else if cfg.immutable {
        quote! { ::std::option::Option::None }
    } else if cfg.protected.is_empty() {
        quote! { ::std::option::Option::Some(#crate_path::allow_peer_delete) }
    } else {
        quote! { ::std::option::Option::None }
    };

    let protected_vars: Vec<Ident> = cfg
        .protected
        .iter()
        .map(|p| Ident::new(&format!("__local_{p}"), Span::call_site()))
        .collect();
    let param_exprs: Vec<TokenStream2> = field_idents
        .iter()
        .zip(&field_names)
        .map(
            |(ident, name)| match cfg.protected.iter().position(|p| p == name) {
                Some(i) => {
                    let var = &protected_vars[i];
                    quote! { #var }
                }
                None => quote! { row.#ident },
            },
        )
        .collect();
    let protected_guard = if cfg.protected.is_empty() {
        quote! {}
    } else {
        let protected_idents: Vec<Ident> = cfg
            .protected
            .iter()
            .map(|p| Ident::new(p, Span::call_site()))
            .collect();
        let protected_tys: Vec<&syn::Type> = cfg
            .protected
            .iter()
            .map(|p| {
                &named
                    .iter()
                    .find(|f| f.ident.as_ref().is_some_and(|i| i == p))
                    .expect("validated protected field")
                    .ty
            })
            .collect();
        let protected_idx: Vec<syn::Index> =
            (0..cfg.protected.len()).map(syn::Index::from).collect();
        let lookup_where = match &cfg.unique {
            None => format!("{pk} = ?1"),
            Some(unique) => format!("{pk} = ?1 OR {unique} = ?2"),
        };
        let protected_sql = format!(
            "SELECT {} FROM {table} WHERE {lookup_where} ORDER BY {} DESC LIMIT 1",
            cfg.protected.join(", "),
            cfg.lww
        );
        quote! {
            let ( #( #protected_vars, )* ) = match conn
                .query_row(#protected_sql, #lww_lookup_params, |r| {
                    ::std::result::Result::Ok(( #( r.get::<_, #protected_tys>(#protected_idx)?, )* ))
                })
                .optional()?
            {
                ::std::option::Option::Some(local) => local,
                ::std::option::Option::None => {
                    #crate_path::replicate_table::audit_reject(
                        #table,
                        &row.#pk_ident,
                        "new row with protected fields from a peer",
                    );
                    continue;
                }
            };
            if #( row.#protected_idents != #protected_vars )||* {
                #crate_path::replicate_table::audit_reject(
                    #table,
                    &row.#pk_ident,
                    "peer change to protected fields dropped",
                );
            }
        }
    };

    let verify_guard = match &cfg.verify {
        None => quote! {},
        Some(verify) => quote! {
            if !#verify(conn, row) {
                #crate_path::replicate_table::audit_reject(
                    #table,
                    &row.#pk_ident,
                    "row failed verification",
                );
                continue;
            }
        },
    };

    let expanded = quote! {
        const _: () = {
            // The replication bundle is a heterogeneous registry of entity rows,
            // so the wire payload is genuinely free-form JSON at this boundary.
            #[allow(clippy::disallowed_types)]
            impl #ty {
                fn __replicate_export(
                    conn: &#crate_path::rusqlite::Connection,
                ) -> #crate_path::anyhow::Result<#crate_path::serde_json::Value> {
                    let mut stmt = conn.prepare(#select_sql)?;
                    let rows = stmt.query_map([], |row| {
                        ::std::result::Result::Ok(#ty {
                            #( #field_idents: row.get(#get_indices)?, )*
                        })
                    })?;
                    let all: ::std::vec::Vec<#ty> =
                        rows.collect::<#crate_path::rusqlite::Result<::std::vec::Vec<_>>>()?;
                    ::std::result::Result::Ok(#crate_path::serde_json::to_value(all)?)
                }

                fn __replicate_merge(
                    conn: &#crate_path::rusqlite::Connection,
                    rows: #crate_path::serde_json::Value,
                ) -> #crate_path::anyhow::Result<usize> {
                    use #crate_path::rusqlite::OptionalExtension;
                    let rows: ::std::vec::Vec<#ty> = #crate_path::serde_json::from_value(rows)?;
                    let mut merged = 0usize;
                    for row in &rows {
                        #verify_guard
                        if let ::std::result::Result::Err(reason) =
                            #crate_path::replicate_table::check_incoming_lww(&row.#lww_ident)
                        {
                            #crate_path::replicate_table::audit_reject(#table, &row.#pk_ident, reason);
                            continue;
                        }
                        let existing: ::std::option::Option<::std::string::String> = conn
                            .query_row(#lww_select_sql, #lww_lookup_params, |r| r.get(0))
                            .optional()?;
                        // Last-write-wins: skip when our copy is at least as new.
                        if let ::std::option::Option::Some(local) = &existing
                            && !#crate_path::replicate_table::lww_str_is_newer(&row.#lww_ident, local)
                        {
                            continue;
                        }
                        #poison_guard
                        #protected_guard
                        // Isolate each row: a single poison collision (e.g. an
                        // incoming pk matching one local row while its unique
                        // value belongs to ANOTHER — a cross-row UNIQUE clash
                        // that ON CONFLICT can't resolve) must NOT abort the
                        // whole entity's merge. Skip it loudly and keep going so
                        // every non-conflicting row still converges; the stuck
                        // row leaves roots mismatched and the engine backs the
                        // peer off rather than storming.
                        match conn.execute(
                            #insert_sql,
                            #crate_path::rusqlite::params![ #( #param_exprs, )* ],
                        ) {
                            ::std::result::Result::Ok(_) => { merged += 1; }
                            ::std::result::Result::Err(e) => {
                                #crate_path::tracing::warn!(
                                    "[replicate] skipped one '{}' row (pk={:?}) — {}; other rows still merged",
                                    #table,
                                    row.#pk_ident,
                                    e
                                );
                            }
                        }
                    }
                    ::std::result::Result::Ok(merged)
                }
            }

            #crate_path::inventory::submit! {
                #crate_path::ReplicatedRegistration {
                    name: #table,
                    export: #ty::__replicate_export,
                    merge: #ty::__replicate_merge,
                    keys: &[ #( #key_literals ),* ],
                    peer_delete: #peer_delete,
                }
            }
        };
    };
    Ok(expanded)
}

fn expand(attr: ToolAttr, item: ItemFn) -> syn::Result<TokenStream2> {
    let crate_path = &attr.crate_path;
    if item.sig.asyncness.is_none() {
        return Err(syn::Error::new_spanned(
            item.sig.fn_token,
            "`#[orca_tool]` requires `async fn`",
        ));
    }
    if let Some(doc) = item.attrs.iter().find(|a| is_doc_comment(a)) {
        return Err(syn::Error::new_spanned(
            doc,
            "doc comments are not descriptions; use `#[orca_tool(..., description = \"...\")]`",
        ));
    }
    let fn_ident = item.sig.ident.clone();
    let fn_name_str = fn_ident.to_string();
    let zst_ident = Ident::new(&snake_to_pascal(&fn_name_str), fn_ident.span());

    // Parse `(args: ArgsTy, ctx: &ToolCtx)`. We accept underscored names too.
    let mut sig_iter = item.sig.inputs.iter();
    let (args_pat, args_ty) = match sig_iter.next() {
        Some(FnArg::Typed(PatType { pat, ty, .. })) => (pat.clone(), (**ty).clone()),
        _ => {
            return Err(syn::Error::new_spanned(
                &item.sig.inputs,
                "expected first param `args: ArgsTy`",
            ));
        }
    };
    // Peek the second arg — we don't use its type (the thunk hardcodes
    // `&ToolCtx`) but require that, if present, it's a typed positional
    // param rather than a `self` receiver. Iteration after the first param
    // is guaranteed by Rust's grammar to be either Typed or absent, so
    // there is no `_` arm to defend against.
    let _ = sig_iter.next();

    // Return type: `Result<OutputTy>` or `Result<OutputTy, ErrTy>` — we only
    // care about OutputTy for the OrcaToolDef::Output projection.
    let output_ty = extract_ok_ty(&item.sig.output).ok_or_else(|| {
        syn::Error::new_spanned(
            &item.sig.output,
            "expected `-> Result<OutputTy>` or `-> Result<OutputTy, _>`",
        )
    })?;

    let description = &attr.description;

    // Explicit `title = "..."` from the macro attr. Emitted as
    // `Option<&'static str>` so the OpenAPI renderer can fall back to the
    // tool name when no title is set. Kept distinct from `description` so
    // authors can have a concise nav label AND a full markdown body.
    let title_tokens = match attr.title.as_ref() {
        Some(s) => quote! { ::core::option::Option::Some(#s) },
        None => quote! { ::core::option::Option::None },
    };

    let domain = attr.domain;
    let verb = attr.verb;
    // Always `domain.verb` — `parse_attr` rejects an empty domain, so there is no
    // bare-name case to fall back to and no way to build a leading-dot name.
    let tool_name = format!("{}.{}", domain.value(), verb.value());
    let remote_ok_lit = attr.remote_ok;
    let read_shaped = verb_shape::is_read_shaped(verb.value().as_str());
    // Opt-in only: `can_mutate` lets a non-admin reach a data mutation, so a
    // hand-written write (plugin install, guest exec, mesh join) must never
    // become one by default. External-system writes declare it explicitly.
    let data_mutation_lit = attr.data_mutation.unwrap_or(false);
    // Every verb that changes something honours `dryRun` (#636, #877). The
    // gate is derived from the verb's own shape so a mutating verb cannot be
    // left ungated by omission. Read-shaped verbs have nothing to plan because they change nothing;
    // everything else gates. `execute_gated = false` remains available for a
    // verb whose write-shaped name is misleading.
    let execute_gated_lit = attr.execute_gated.unwrap_or(!read_shaped);
    let dry_run_aware_lit = attr.dry_run_aware;
    let reaches = &attr.reaches;
    let tool_calls = &attr.tool_calls;
    let tool_callable_lit = attr.tool_callable;
    let remote_admin_lit = attr.remote_admin;
    let second_factor_lit = attr.second_factor;
    let id_tokens = match &attr.id {
        Some(id) => quote! { ::core::option::Option::Some(#id) },
        None => quote! { ::core::option::Option::None },
    };
    let risk_variant = syn::Ident::new(
        attr.risk
            .unwrap_or(if read_shaped { "Low" } else { "Medium" }),
        Span::call_site(),
    );
    // REQUIRED_ROLE: explicit `role = "..."` wins; otherwise default-deny
    // derives from the verb — read-shaped verbs (`list`/`detail`/`search`) get
    // "any", anything else gets "admin". This closes C2 (default-deny on
    // mutating endpoints) — see `feedback_crud_unification_blocks_security`.
    let role_const = match attr.role.as_ref() {
        Some(s) => quote! { const REQUIRED_ROLE: &'static str = #s; },
        None => {
            let derived = if read_shaped { "any" } else { "admin" };
            quote! { const REQUIRED_ROLE: &'static str = #derived; }
        }
    };

    // Decide whether to render an args binding `let args = ...` (real ident)
    // or just discard (underscored).
    let needs_args_binding = match &*args_pat {
        Pat::Ident(p) => !p.ident.to_string().starts_with('_'),
        _ => true,
    };
    let args_param = if needs_args_binding {
        quote! { #args_pat: #args_ty }
    } else {
        quote! { _args: #args_ty }
    };
    let args_forward = if needs_args_binding {
        // The annotated fn keeps using its original parameter name; we just
        // forward by re-binding to that name.
        match &*args_pat {
            Pat::Ident(p) => {
                let id = &p.ident;
                quote! { #id }
            }
            _ => quote! { __orca_args },
        }
    } else {
        quote! { _args }
    };

    let ctx_param_name = Ident::new("ctx", Span::call_site());
    let ctx_param = quote! { #ctx_param_name: &#crate_path::contract::ToolCtx };

    // Peer dispatch is universal: every tool with `remote_ok = true` (i.e.
    // not `local_only`) gets the proxy stanza. The trigger lives on
    // `ToolCtx::peer()` — populated by the CLI `--peer <h>` flag, REST
    // `X-Orca-Peer` header, or MCP envelope — so individual Args structs no
    // longer carry a `peer_id` field. `local_only = true` opts out.
    let emit_peer_dispatch = attr.remote_ok;
    if attr.refresh_runtime && !emit_peer_dispatch {
        return Err(syn::Error::new_spanned(
            &item.sig.inputs,
            "refresh_runtime=true is meaningless on a local_only tool",
        ));
    }
    let refresh_runtime_stanza = if attr.refresh_runtime {
        quote! {
            // Best-effort: force-refresh the peer's runtime snapshot so the
            // UI reflects state mutated by this tool immediately instead of
            // waiting for the next mesh poll. Default trait impl is a no-op;
            // mesh's MeshRemoteExec fetches `system.detail` and updates its
            // in-memory runtime cache. The backoff loop covers the
            // daemon-restart gap for tools that swap the peer's binary.
            let __svc_refresh = ::std::sync::Arc::clone(&__svc);
            let __peer_refresh = __peer_id.clone();
            #crate_path::reactor::spawn_detached(async move {
                for __delay_ms in [500u64, 2000, 5000, 10_000, 20_000] {
                    #crate_path::time::sleep(
                        ::std::time::Duration::from_millis(__delay_ms)
                    ).await;
                    if __svc_refresh
                        .refresh_peer_runtime(&__peer_refresh)
                        .await
                        .is_ok()
                    {
                        return;
                    }
                }
            });
        }
    } else {
        quote! {}
    };
    // local_only tools must reject `--peer <h>` clearly rather than silently
    // running on the controller. The opt-out is intentional, the user's
    // intent isn't — surface it.
    let local_only_reject_stanza = if !emit_peer_dispatch {
        quote! {
            if let ::core::option::Option::Some(__peer) = #ctx_param_name.peer() {
                return ::core::result::Result::Err(#crate_path::anyhow::anyhow!(
                    "tool `{}` is local_only and cannot be dispatched to peer `{}`",
                    #tool_name, __peer,
                ));
            }
        }
    } else {
        quote! {}
    };
    // A dry run stays one across the hop: `dryRun: true` for a current peer,
    // and the verb's own apply opt-ins cleared for one that ignores `dryRun`.
    // Otherwise a gated verb sends `execute: true`, keeping an older peer,
    // whose gate still plans by default, applying instead of answering with a
    // plan that cannot decode as this verb's output.
    let forward_dry_run_stanza = if execute_gated_lit || dry_run_aware_lit {
        quote! {
            if #ctx_param_name.dry_run() {
                <#zst_ident as #crate_path::contract::OrcaToolDef>::neutralize_for_dry_run(&mut __fwd_args);
            }
        }
    } else {
        quote! {}
    };
    let forward_flag_stanza = if execute_gated_lit || dry_run_aware_lit {
        let field = if execute_gated_lit {
            quote! { if #ctx_param_name.dry_run() { #crate_path::contract::plan::DRY_RUN_FIELD } else { #crate_path::contract::plan::EXECUTE_FIELD } }
        } else {
            quote! { #crate_path::contract::plan::DRY_RUN_FIELD }
        };
        let guard = if execute_gated_lit {
            quote! {}
        } else {
            quote! { #ctx_param_name.dry_run() && }
        };
        quote! {
            let mut __args_value = __args_value;
            if #guard let ::core::option::Option::Some(__obj) = __args_value.as_object_mut()
            {
                __obj.insert(
                    ::std::string::ToString::to_string(#field),
                    #crate_path::serde_json::Value::Bool(true),
                );
            }
        }
    } else {
        quote! {}
    };
    let neutralize_fn = match attr.dry_run_neutralize.as_ref() {
        Some(path) => quote! {
            const DRY_RUN_NEUTRALIZES: bool = true;
            fn neutralize_for_dry_run(args: &mut Self::Args) {
                #path(args)
            }
        },
        None => quote! {},
    };
    let peer_dispatch_stanza = if emit_peer_dispatch {
        quote! {
            if let ::core::option::Option::Some(__peer_id) =
                #ctx_param_name.peer().map(::std::string::ToString::to_string)
            {
                let __svc = #ctx_param_name
                    .service::<::std::sync::Arc<dyn #crate_path::contract::RemoteExec>>()?;
                #[allow(unused_mut)]
                let mut __fwd_args = #args_forward;
                #forward_dry_run_stanza
                let __args_value = #crate_path::serde_json::to_value(&__fwd_args)
                    .map_err(|e| #crate_path::anyhow::anyhow!("peer_dispatch: serialize args: {e}"))?;
                #forward_flag_stanza
                // Forward the ctx's ambient operator identity; the transport
                // mints a signed caller token from it (project-remote-exec-full-fix
                // S1–S4). `None` on unauthenticated paths.
                let __out_value = __svc
                    .exec(
                        &__peer_id,
                        #tool_name,
                        __args_value,
                        #ctx_param_name.caller(),
                        #ctx_param_name.correlation_id().map(::std::string::ToString::to_string),
                    )
                    .await?;
                let __out: #output_ty = #crate_path::serde_json::from_value(__out_value)
                    .map_err(|e| #crate_path::anyhow::anyhow!(
                        "peer_dispatch: decode {} output from peer {}: {}",
                        #tool_name, __peer_id, e,
                    ))?;
                #refresh_runtime_stanza
                return ::core::result::Result::Ok(__out);
            }
        }
    } else {
        quote! {}
    };

    let inner_fn = item;

    // CLI behaviour: default emits register_op! unconditionally; `manual`/
    // `skip` mirror the existing semantics. The `#[cfg(feature = "cli")]`
    // gate was removed because CLI/MCP/REST are structurally automatic
    // from `#[orca_tool]` — see feedback_rest_verbs_for_tool_surfaces and
    // the user's directive that specifying `cli` at all is the bug. The
    // emission depends on `clap`, which `dispatch` already takes as a
    // hard dep — no downstream feature toggling is needed.
    let cli_block = match attr.cli_mode.as_ref().map(|i| i.to_string()).as_deref() {
        Some("manual") | Some("skip") => quote! {},
        _ => quote! {
            const _: () = {
                #crate_path::dispatch::register_op! {
                    crate_path: #crate_path,
                    tool: #zst_ident,
                    domain: #domain,
                    verb: #verb,
                    summary: <#zst_ident as #crate_path::contract::OrcaToolDef>::DESCRIPTION,
                }
            };
        },
    };

    // OpenAPI emission — unconditional (the spec is built from schemars, no
    // native deps needed). Every tool gets one `/api/v1/<NAME>` POST entry
    // injected into the spec at runtime.
    let openapi_block = quote! {
        #crate_path::inventory::submit! {
            #crate_path::dispatch::openapi::OpenApiToolRegistration {
                name: #tool_name,
                title: #title_tokens,
                description: #description,
                domain: #domain,
                args_schema: || {
                    #crate_path::serde_json::to_value(
                        #crate_path::schemars::schema_for!(<#zst_ident as #crate_path::contract::OrcaToolDef>::Args)
                    ).unwrap_or(#crate_path::serde_json::Value::Object(#crate_path::serde_json::Map::new()))
                },
                output_schema: || {
                    #crate_path::serde_json::to_value(
                        #crate_path::schemars::schema_for!(<#zst_ident as #crate_path::contract::OrcaToolDef>::Output)
                    ).unwrap_or(#crate_path::serde_json::Value::Object(#crate_path::serde_json::Map::new()))
                },
            }
        }
    };

    let expanded = quote! {
        #inner_fn

        #[allow(non_camel_case_types)]
        pub struct #zst_ident;

        impl #crate_path::contract::OrcaToolDef for #zst_ident {
            const ID: ::core::option::Option<&'static str> = #id_tokens;
            const NAME: &'static str = #tool_name;
            const DESCRIPTION: &'static str = #description;
            const REMOTE_OK: bool = #remote_ok_lit;
            // local_only is the inverse of remote_ok by convention (a tool
            // that can't be dispatched to a remote peer also can't be
            // proxied through the local daemon's HTTP — it must run in the
            // calling process). Same lit, opposite polarity.
            const LOCAL_ONLY: bool = !#remote_ok_lit;
            const DATA_MUTATION: bool = #data_mutation_lit;
            const EXECUTE_GATED: bool = #execute_gated_lit;
            const RISK: #crate_path::contract::Risk = #crate_path::contract::Risk::#risk_variant;
            const DRY_RUN_AWARE: bool = #dry_run_aware_lit;
            const REACHES: &'static [&'static str] = &[#(#reaches),*];
            const TOOL_CALLS: &'static [&'static str] = &[#(#tool_calls),*];
            const TOOL_CALLABLE: bool = #tool_callable_lit;
            const REMOTE_ADMIN: bool = #remote_admin_lit;
            #role_const
            const REQUIRES_SECOND_FACTOR: bool = #second_factor_lit;
            type Args = #args_ty;
            type Output = #output_ty;
            #neutralize_fn
        }

        impl #crate_path::contract::OrcaOp for #zst_ident {
            const DOMAIN: &'static str = #domain;
            const VERB: &'static str = #verb;
        }

        #[#crate_path::async_trait::async_trait]
        impl #crate_path::contract::OrcaTool for #zst_ident {
            async fn run(
                #args_param,
                #ctx_param,
            ) -> #crate_path::anyhow::Result<#output_ty> {
                #local_only_reject_stanza
                #peer_dispatch_stanza
                #fn_ident(#args_forward, #ctx_param_name).await
            }
        }

        #crate_path::inventory::submit! {
            #crate_path::dispatch::ToolRegistration {
                name: #tool_name,
                make_erased: || ::std::boxed::Box::new(
                    #crate_path::dispatch::ToolWrapper::<#zst_ident>(::std::marker::PhantomData)
                ),
            }
        }

        #cli_block
        #openapi_block
    };

    Ok(expanded)
}

fn extract_ok_ty(ret: &ReturnType) -> Option<Type> {
    let ty = match ret {
        ReturnType::Type(_, t) => t,
        _ => return None,
    };
    // Match `Result<T>` or `Result<T, E>` — we accept any path ending in `Result`.
    let path = match &**ty {
        Type::Path(tp) => &tp.path,
        _ => return None,
    };
    let last = path.segments.last()?;
    if last.ident != "Result" {
        return None;
    }
    let args = match &last.arguments {
        syn::PathArguments::AngleBracketed(a) => a,
        _ => return None,
    };
    args.args.iter().find_map(|a| match a {
        syn::GenericArgument::Type(t) => Some(t.clone()),
        _ => None,
    })
}

pub(crate) fn is_doc_comment(attr: &syn::Attribute) -> bool {
    attr.path().is_ident("doc") && matches!(attr.meta, syn::Meta::NameValue(_))
}

fn snake_to_pascal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut cap = true;
    for c in s.chars() {
        if c == '_' {
            cap = true;
        } else if cap {
            out.extend(c.to_uppercase());
            cap = false;
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;
    use syn::parse_quote;

    // ── tool id ───────────────────────────────────────────────────────────────

    const GOOD_ID: &str = "019a5c1e-7b3a-7c4d-8e2f-0123456789ab";

    fn parse_id_attr(extra: &str) -> syn::Result<ToolAttr> {
        syn::parse_str(&format!(
            "domain = \"d\", verb = \"list\", description = \"d\"{extra}"
        ))
    }

    #[test]
    fn derived_crud_tool_ids_are_stable_canonical_uuidv7s() {
        let id = derived_tool_id("nfs.create");
        assert!(is_canonical_uuidv7(&id), "{id}");
        assert_eq!(id, derived_tool_id("nfs.create"));
        assert_ne!(id, derived_tool_id("nfs.update"));
    }

    #[test]
    fn tool_attr_accepts_canonical_uuidv7_id() {
        let attr = parse_id_attr(&format!(", id = \"{GOOD_ID}\"")).unwrap();
        assert_eq!(attr.id.unwrap().value(), GOOD_ID);
    }

    #[test]
    fn tool_attr_id_is_optional() {
        assert!(parse_id_attr("").unwrap().id.is_none());
    }

    #[test]
    fn tool_attr_rejects_invalid_ids() {
        for bad in [
            "",
            "not-a-uuid",
            "019a5c1e-7b3a-4c4d-8e2f-0123456789ab",
            "019A5C1E-7B3A-7C4D-8E2F-0123456789AB",
            "019a5c1e7b3a7c4d8e2f0123456789ab",
            "019a5c1e-7b3a-7c4d-ce2f-0123456789ab",
            "019a5c1e-7b3a-7c4d-8e2f-0123456789a",
        ] {
            let err = parse_id_attr(&format!(", id = \"{bad}\"")).err();
            assert!(err.is_some(), "accepted {bad:?}");
        }
    }

    // ── orca_async ────────────────────────────────────────────────────────────

    #[test]
    fn orca_async_rewrites_trait_required_and_provided_methods() {
        let out = orca_async::expand(quote! {
            pub trait Backend: Send + Sync {
                fn name(&self) -> &str;
                async fn emit(&self, event: &Event) -> Result<Msg, Err>;
                async fn ping(&self) -> bool { true }
            }
        })
        .to_string();
        // The sync method is untouched.
        assert!(out.contains("fn name"));
        // async fns lose `async` and gain a boxed Send future return.
        assert!(!out.contains("async fn"));
        assert!(out.contains("Pin") && out.contains("dyn") && out.contains("Future"));
        assert!(out.contains("Send"));
        // Borrowed params/receiver get lifetimes tied to 'async_trait.
        assert!(out.contains("'async_trait"));
        assert!(out.contains("Self : 'async_trait") || out.contains("Self: 'async_trait"));
        // The provided method's body is wrapped in a pinned async block.
        assert!(out.contains("Box :: pin") || out.contains("Box::pin"));
    }

    #[test]
    fn orca_async_wraps_impl_bodies_and_leaves_sync_alone() {
        let out = orca_async::expand(quote! {
            impl Backend for NtfyBackend {
                fn name(&self) -> &str { &self.name }
                async fn emit(&self, event: &Event) -> Result<Msg, Err> { send(event).await }
            }
        })
        .to_string();
        assert!(!out.contains("async fn"));
        assert!(out.contains("Box :: pin") || out.contains("Box::pin"));
        // The non-async accessor body is unchanged (not wrapped).
        assert!(out.contains("& self . name"));
    }

    #[test]
    fn orca_async_threads_elided_refs_in_generic_args_only() {
        let out = orca_async::expand(quote! {
            impl<'a> Backend for B<'a> {
                async fn rm(&self, src: Option<&str>, named: Option<&'a str>) -> bool { true }
            }
        })
        .to_string();
        assert!(out.contains("Option < & 'life1 str >"));
        assert!(out.contains("Option < & 'a str >"));
        assert!(!out.contains("'a : 'async_trait"), "{out}");
        assert!(
            out.contains("fn rm < 'life0 , 'life1 , 'async_trait >"),
            "{out}"
        );
    }

    #[test]
    fn orca_async_rejects_non_trait_non_impl() {
        let out = orca_async::expand(quote! {
            struct S;
        })
        .to_string();
        assert!(out.contains("compile_error"));
    }

    // ── snake_to_pascal ───────────────────────────────────────────────────────

    #[test]
    fn snake_to_pascal_capitalizes_single_word() {
        assert_eq!(snake_to_pascal("host"), "Host");
    }

    #[test]
    fn snake_to_pascal_handles_multiple_segments() {
        assert_eq!(snake_to_pascal("host_info_v2"), "HostInfoV2");
    }

    #[test]
    fn snake_to_pascal_handles_empty_string() {
        assert_eq!(snake_to_pascal(""), "");
    }

    #[test]
    fn snake_to_pascal_handles_leading_and_trailing_underscores() {
        // Leading/trailing underscores trigger the `cap = true` branch
        // without consuming a char — exercises both the `if c == '_'` and
        // `else if cap` branches.
        assert_eq!(snake_to_pascal("_foo_"), "Foo");
    }

    #[test]
    fn tool_attr_description_is_a_string_literal() {
        let attr = parse_attr(quote!(domain = "x", verb = "y", description = "Does y.")).unwrap();
        assert_eq!(attr.description.value(), "Does y.");
        assert!(parse_attr(quote!(domain = "x", verb = "y", description = 3)).is_err());
    }

    // ── extract_ok_ty ─────────────────────────────────────────────────────────

    #[test]
    fn extract_ok_ty_handles_result_single_arg() {
        let ret: ReturnType = parse_quote!(-> Result<u32>);
        let ty = extract_ok_ty(&ret).expect("ok type extracted");
        assert_eq!(quote!(#ty).to_string(), "u32");
    }

    #[test]
    fn extract_ok_ty_handles_result_two_args() {
        let ret: ReturnType = parse_quote!(-> Result<String, MyErr>);
        let ty = extract_ok_ty(&ret).unwrap();
        assert_eq!(quote!(#ty).to_string(), "String");
    }

    #[test]
    fn extract_ok_ty_returns_none_for_unit_return() {
        let ret: ReturnType = ReturnType::Default;
        assert!(extract_ok_ty(&ret).is_none());
    }

    #[test]
    fn extract_ok_ty_returns_none_for_non_result_path() {
        let ret: ReturnType = parse_quote!(-> Option<u32>);
        assert!(extract_ok_ty(&ret).is_none());
    }

    #[test]
    fn extract_ok_ty_returns_none_for_non_path_type() {
        // Tuple type — not a Type::Path.
        let ret: ReturnType = parse_quote!(-> (u32, u32));
        assert!(extract_ok_ty(&ret).is_none());
    }

    #[test]
    fn extract_ok_ty_returns_none_for_path_without_angle_brackets() {
        let ret: ReturnType = parse_quote!(-> Result);
        assert!(extract_ok_ty(&ret).is_none());
    }

    // ── lit_str ───────────────────────────────────────────────────────────────

    #[test]
    fn lit_str_accepts_string_literal() {
        let expr: Expr = parse_quote!("hello");
        assert_eq!(lit_str(&expr).unwrap().value(), "hello");
    }

    #[test]
    fn lit_str_rejects_non_string_literal() {
        let expr: Expr = parse_quote!(42);
        assert!(lit_str(&expr).is_err());
    }

    // ── ToolAttr parsing ──────────────────────────────────────────────────────

    fn parse_attr(ts: proc_macro2::TokenStream) -> syn::Result<ToolAttr> {
        syn::parse2(ts)
    }

    #[test]
    fn tool_attr_parses_minimum_required_fields() {
        let attr = parse_attr(quote!(description = "d", domain = "host", verb = "info")).unwrap();
        assert_eq!(attr.domain.value(), "host");
        assert_eq!(attr.verb.value(), "info");
        // remote_ok defaults to true (2026-05-28).
        assert!(attr.remote_ok);
        assert!(attr.cli_mode.is_none());
        assert!(attr.role.is_none());
    }

    #[test]
    fn tool_attr_local_only_flips_remote_ok_off() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            local_only = true
        ))
        .unwrap();
        assert!(!attr.remote_ok);
    }

    #[test]
    fn tool_attr_local_only_false_is_noop() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            local_only = false
        ))
        .unwrap();
        assert!(attr.remote_ok);
    }

    #[test]
    fn tool_attr_parses_all_optional_fields() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            remote_ok = true,
            cli = manual,
            role = "admin"
        ))
        .unwrap();
        assert!(attr.remote_ok);
        assert_eq!(attr.cli_mode.unwrap().to_string(), "manual");
        assert_eq!(attr.role.unwrap().value(), "admin");
    }

    #[test]
    fn tool_attr_accepts_cli_as_string_literal() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            cli = "skip"
        ))
        .unwrap();
        assert_eq!(attr.cli_mode.unwrap().to_string(), "skip");
    }

    #[test]
    fn tool_attr_rejects_non_bool_remote_ok() {
        let err = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            remote_ok = "true"
        ))
        .err()
        .expect("expected parse error");
        assert!(err.to_string().contains("remote_ok"));
    }

    #[test]
    fn tool_attr_accepts_super_admin_role() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            role = "super-admin",
            local_only = true
        ))
        .unwrap();
        assert_eq!(attr.role.unwrap().value(), "super-admin");
        let err = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            role = "super-admin"
        ))
        .err()
        .expect("remote super-admin");
        assert!(err.to_string().contains("local_only"), "{err}");
    }

    #[test]
    fn tool_attr_rejects_invalid_role_value() {
        let err = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            role = "wizard"
        ))
        .err()
        .expect("expected parse error");
        assert!(err.to_string().contains("role must be"));
    }

    #[test]
    fn tool_attr_rejects_unknown_key() {
        let err = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            banana = "split"
        ))
        .err()
        .expect("expected parse error");
        assert!(err.to_string().contains("unknown key"));
    }

    #[test]
    fn tool_attr_rejects_missing_domain() {
        let err = parse_attr(quote!(description = "d", verb = "y"))
            .err()
            .expect("expected parse error");
        assert!(err.to_string().contains("missing `domain"));
    }

    #[test]
    fn tool_attr_rejects_missing_verb() {
        let err = parse_attr(quote!(description = "d", domain = "x"))
            .err()
            .expect("expected parse error");
        assert!(err.to_string().contains("missing `verb"));
    }

    #[test]
    fn tool_attr_rejects_empty_domain() {
        // An empty domain used to compose a bare top-level tool name, minting a
        // phantom top-level endpoint and OpenAPI tag for one operation.
        for empty in ["", " ", "\t"] {
            let err = parse_attr(quote!(description = "d", domain = #empty, verb = "update"))
                .err()
                .unwrap_or_else(|| panic!("expected empty domain {empty:?} to be rejected"));
            let msg = err.to_string();
            assert!(
                msg.contains("`domain` must not be empty"),
                "unexpected error for {empty:?}: {msg}"
            );
            assert!(
                msg.contains("CLI_ALIASES"),
                "error should point at the supported alternative: {msg}"
            );
        }
    }

    #[test]
    fn tool_attr_defaults_crate_path_to_plugin_toolkit() {
        let attr = parse_attr(quote!(description = "d", domain = "x", verb = "y")).unwrap();
        let crate_path = &attr.crate_path;
        let rendered = quote!(#crate_path).to_string();
        assert!(
            rendered.contains("plugin_toolkit"),
            "expected default crate_path to be ::plugin_toolkit, got: {rendered}"
        );
    }

    #[test]
    fn tool_attr_parses_crate_path_override() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            crate = ::macro_runtime
        ))
        .unwrap();
        let crate_path = &attr.crate_path;
        let rendered = quote!(#crate_path).to_string();
        assert!(
            rendered.contains("macro_runtime"),
            "expected crate_path to be ::macro_runtime, got: {rendered}"
        );
    }

    #[test]
    fn tool_attr_rejects_non_ident_cli_mode_expr() {
        // `cli = 42` — not an ident, not a string.
        let err = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            cli = 42
        ))
        .err()
        .expect("expected parse error");
        assert!(err.to_string().contains("expected ident"));
    }

    // ── expand ────────────────────────────────────────────────────────────────

    fn ok_fn() -> ItemFn {
        parse_quote! {
            async fn host_info(args: HostInfoArgs, ctx: &ToolCtx) -> anyhow::Result<HostInfoOutput> {
                let _ = args;
                let _ = ctx;
                Ok(HostInfoOutput {})
            }
        }
    }

    fn attr_ok() -> ToolAttr {
        parse_attr(quote!(description = "d", domain = "host", verb = "info")).unwrap()
    }

    #[test]
    fn expand_emits_zst_and_orca_tool_def_for_minimal_input() {
        let out = expand(attr_ok(), ok_fn()).unwrap().to_string();
        assert!(out.contains("pub struct HostInfo"), "got: {out}");
        assert!(out.contains("OrcaToolDef"), "got: {out}");
        assert!(out.contains("\"host.info\""), "got: {out}");
        assert!(
            out.contains("const DESCRIPTION : & 'static str = \"d\""),
            "got: {out}"
        );
    }

    #[test]
    fn expand_with_remote_ok_emits_const_remote_ok_true() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "v",
            remote_ok = true
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("REMOTE_OK : bool = true"), "got: {out}");
    }

    #[test]
    fn dry_run_aware_defaults_off_and_is_settable() {
        let out = expand(attr_ok(), ok_fn()).unwrap().to_string();
        assert!(out.contains("DRY_RUN_AWARE : bool = false"), "got: {out}");
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "v",
            dry_run_aware = true
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("DRY_RUN_AWARE : bool = true"), "got: {out}");
    }

    #[test]
    fn expand_with_role_emits_required_role_override() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "v",
            role = "admin"
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(
            out.contains("REQUIRED_ROLE : & 'static str = \"admin\""),
            "got: {out}"
        );
    }

    #[test]
    fn expand_without_role_derives_required_role_from_verb() {
        // A write-shaped verb defaults to "admin". (`info` used to be the
        // example here and derived "admin" only because the read-shaped set was
        // `list|detail|search`; reading info changes nothing — #636.)
        let attr = parse_attr(quote!(description = "d", domain = "h", verb = "create")).unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(
            out.contains("REQUIRED_ROLE : & 'static str = \"admin\""),
            "got: {out}"
        );
    }

    // #636: one predicate drives role and the dry-run gate, so they cannot
    // disagree. `data_mutation` is NOT derived: it opens the verb to non-admin
    // `can_mutate` callers, so it is opt-in only.
    #[test]
    fn a_write_shaped_verb_is_gated_and_admin_but_not_a_data_mutation() {
        let attr = parse_attr(quote!(description = "d", domain = "h", verb = "delete")).unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("EXECUTE_GATED : bool = true"), "got: {out}");
        assert!(out.contains("DATA_MUTATION : bool = false"), "got: {out}");
        assert!(
            out.contains("REQUIRED_ROLE : & 'static str = \"admin\""),
            "got: {out}"
        );
    }

    #[test]
    fn reaches_is_emitted_into_the_tool_def() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "list",
            reaches = ["h.vm_list", "h.vm_get"]
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(
            out.contains("REACHES : & 'static [& 'static str] = & [\"h.vm_list\" , \"h.vm_get\"]"),
            "got: {out}"
        );
    }

    #[test]
    fn reaches_defaults_to_empty() {
        let attr = parse_attr(quote!(description = "d", domain = "h", verb = "list")).unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(
            out.contains("REACHES : & 'static [& 'static str] = & []"),
            "got: {out}"
        );
    }

    #[test]
    fn reaches_rejects_empty_duplicate_and_non_array() {
        for ts in [
            quote!(domain = "h", verb = "list", reaches = [""]),
            quote!(domain = "h", verb = "list", reaches = ["a", "a"]),
            quote!(domain = "h", verb = "list", reaches = "a"),
            quote!(domain = "h", verb = "list", reaches = [1]),
        ] {
            assert!(parse_attr(ts).is_err());
        }
    }

    #[test]
    fn tool_calls_is_emitted_into_the_tool_def() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "list",
            tool_calls = ["service.create", "docker.*"]
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(
            out.contains(
                "TOOL_CALLS : & 'static [& 'static str] = & [\"service.create\" , \"docker.*\"]"
            ),
            "got: {out}"
        );
    }

    #[test]
    fn tool_callable_defaults_off_and_is_emitted_when_set() {
        let off = expand(
            parse_attr(quote!(description = "d", domain = "h", verb = "list")).unwrap(),
            ok_fn(),
        )
        .unwrap()
        .to_string();
        assert!(off.contains("TOOL_CALLABLE : bool = false"), "got: {off}");
        let on = expand(
            parse_attr(quote!(
                description = "d",
                domain = "h",
                verb = "list",
                tool_callable = true
            ))
            .unwrap(),
            ok_fn(),
        )
        .unwrap()
        .to_string();
        assert!(on.contains("TOOL_CALLABLE : bool = true"), "got: {on}");
        assert!(
            parse_attr(quote!(
                description = "d",
                domain = "h",
                verb = "list",
                tool_callable = "yes"
            ))
            .is_err()
        );
    }

    #[test]
    fn remote_admin_defaults_off_and_is_emitted_when_set() {
        let off = expand(
            parse_attr(quote!(description = "d", domain = "h", verb = "list")).unwrap(),
            ok_fn(),
        )
        .unwrap()
        .to_string();
        assert!(off.contains("REMOTE_ADMIN : bool = false"), "got: {off}");
        let on = expand(
            parse_attr(quote!(
                description = "d",
                domain = "h",
                verb = "list",
                remote_admin = true
            ))
            .unwrap(),
            ok_fn(),
        )
        .unwrap()
        .to_string();
        assert!(on.contains("REMOTE_ADMIN : bool = true"), "got: {on}");
        assert!(
            parse_attr(quote!(
                description = "d",
                domain = "h",
                verb = "list",
                remote_admin = "yes"
            ))
            .is_err()
        );
    }

    #[test]
    fn tool_calls_rejects_bad_globs_duplicates_and_non_array() {
        for ts in [
            quote!(domain = "h", verb = "list", tool_calls = [""]),
            quote!(domain = "h", verb = "list", tool_calls = ["*"]),
            quote!(domain = "h", verb = "list", tool_calls = [".*"]),
            quote!(domain = "h", verb = "list", tool_calls = ["a*.x"]),
            quote!(domain = "h", verb = "list", tool_calls = ["a", "a"]),
            quote!(domain = "h", verb = "list", tool_calls = "a"),
        ] {
            assert!(parse_attr(ts).is_err());
        }
    }

    #[test]
    fn data_mutation_is_set_only_when_declared() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "create",
            data_mutation = true
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("DATA_MUTATION : bool = true"), "got: {out}");
    }

    #[test]
    fn a_dotted_verb_is_classified_by_its_last_segment() {
        // `remediation.get` is a get and `update.status` is a status. Matching
        // the whole string made both write-shaped, which gated two pure reads.
        assert!(verb_shape::is_read_shaped("remediation.get"));
        assert!(verb_shape::is_read_shaped("update.status"));
        // The write-shaped ones stay write-shaped.
        assert!(!verb_shape::is_read_shaped("remediation.set"));
        assert!(!verb_shape::is_read_shaped("share.repair-permissions"));
        assert!(!verb_shape::is_read_shaped("mount.create"));
    }

    #[test]
    fn a_read_shaped_verb_is_none_of_those() {
        for verb in ["health", "status", "logs", "history", "info", "exports"] {
            let attr = parse_attr(quote!(description = "d", domain = "h", verb = #verb)).unwrap();
            let out = expand(attr, ok_fn()).unwrap().to_string();
            assert!(
                out.contains("EXECUTE_GATED : bool = false"),
                "verb={verb} must not gate a read: {out}"
            );
            assert!(
                out.contains("DATA_MUTATION : bool = false"),
                "verb={verb} reads, so it mutates nothing: {out}"
            );
            assert!(
                out.contains("REQUIRED_ROLE : & 'static str = \"any\""),
                "verb={verb} got: {out}"
            );
        }
    }

    /// `system.profile` changes how a plugin's next process launches, so it
    /// must derive as an admin-only, execute-gated write despite its
    /// noun-shaped name.
    #[test]
    fn a_noun_shaped_write_verb_is_not_read_shaped() {
        assert!(!verb_shape::is_read_shaped("profile"));
        let attr = parse_attr(quote!(
            description = "d",
            domain = "system",
            verb = "profile"
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("DATA_MUTATION : bool = false"), "got: {out}");
        assert!(
            out.contains("REQUIRED_ROLE : & 'static str = \"admin\""),
            "got: {out}"
        );
        assert!(out.contains("EXECUTE_GATED : bool = true"), "got: {out}");
    }

    /// `identity.privilege.audit` is a pure filesystem read, so `audit`
    /// derives no mutation and no gate.
    #[test]
    fn audit_is_read_shaped() {
        assert!(verb_shape::is_read_shaped("audit"));
        assert!(verb_shape::is_read_shaped("privilege.audit"));
        assert!(verb_shape::is_read_shaped("backends_check"));
    }

    #[test]
    fn risk_derives_low_for_reads_and_medium_otherwise_never_high() {
        for (verb, want) in [
            ("list", "Low"),
            ("health", "Low"),
            ("delete", "Medium"),
            ("create", "Medium"),
        ] {
            let attr = parse_attr(quote!(description = "d", domain = "h", verb = #verb)).unwrap();
            let out = expand(attr, ok_fn()).unwrap().to_string();
            assert!(
                out.contains(&format!("Risk :: {want} ;")),
                "verb={verb} got: {out}"
            );
        }
    }

    #[test]
    fn explicit_risk_wins_over_the_derivation() {
        for (lit, want) in [("low", "Low"), ("medium", "Medium"), ("high", "High")] {
            let attr =
                parse_attr(quote!(description = "d", domain = "h", verb = "delete", risk = #lit))
                    .unwrap();
            let out = expand(attr, ok_fn()).unwrap().to_string();
            assert!(
                out.contains(&format!("Risk :: {want} ;")),
                "risk={lit} got: {out}"
            );
        }
    }

    #[test]
    fn an_unknown_risk_is_a_compile_error() {
        let err = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "delete",
            risk = "critical"
        ))
        .err()
        .expect("must reject");
        assert!(err.to_string().contains("risk must be"), "got: {err}");
    }

    #[test]
    fn an_explicit_opt_out_still_wins_over_the_derivation() {
        // `auth.login` needs this: a login cannot be planned.
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "login",
            execute_gated = false
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("EXECUTE_GATED : bool = false"), "got: {out}");
    }

    #[test]
    fn an_explicit_data_mutation_opt_out_wins_over_the_derivation() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "delete",
            data_mutation = false
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("DATA_MUTATION : bool = false"), "got: {out}");
        assert!(out.contains("EXECUTE_GATED : bool = true"), "got: {out}");
    }

    #[test]
    fn expand_without_role_derives_any_for_read_verbs() {
        for verb in ["list", "detail", "search"] {
            let attr = parse_attr(quote!(description = "d", domain = "h", verb = #verb)).unwrap();
            let out = expand(attr, ok_fn()).unwrap().to_string();
            assert!(
                out.contains("REQUIRED_ROLE : & 'static str = \"any\""),
                "verb={verb} got: {out}"
            );
        }
    }

    #[test]
    fn expand_cli_manual_skips_register_op_block() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "v",
            cli = manual
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(!out.contains("register_op"), "got: {out}");
    }

    #[test]
    fn expand_cli_skip_also_skips_register_op_block() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "v",
            cli = skip
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(!out.contains("register_op"), "got: {out}");
    }

    #[test]
    fn expand_default_cli_emits_register_op_block() {
        let out = expand(attr_ok(), ok_fn()).unwrap().to_string();
        assert!(out.contains("register_op"), "got: {out}");
    }

    #[test]
    fn expand_rejects_non_async_fn() {
        let item: ItemFn = parse_quote! {
            fn host_info(args: A, ctx: &ToolCtx) -> anyhow::Result<O> { unimplemented!() }
        };
        let err = expand(attr_ok(), item).expect_err("expected parse error");
        assert!(err.to_string().contains("async fn"));
    }

    #[test]
    fn expand_rejects_fn_with_no_args() {
        let item: ItemFn = parse_quote! {
            async fn host_info() -> anyhow::Result<O> { unimplemented!() }
        };
        let err = expand(attr_ok(), item).expect_err("expected parse error");
        assert!(err.to_string().contains("expected first param"));
    }

    #[test]
    fn expand_rejects_unparseable_return_type() {
        let item: ItemFn = parse_quote! {
            async fn host_info(args: A, ctx: &ToolCtx) -> Option<O> { unimplemented!() }
        };
        let err = expand(attr_ok(), item).expect_err("expected parse error");
        assert!(err.to_string().contains("Result"));
    }

    #[test]
    fn expand_underscored_args_param_uses_discarded_binding() {
        let item: ItemFn = parse_quote! {
            async fn host_info(_args: A, ctx: &ToolCtx) -> anyhow::Result<O> {
                let _ = ctx;
                unimplemented!()
            }
        };
        let out = expand(attr_ok(), item).unwrap().to_string();
        // The thunk should declare a `_args` param rather than re-binding.
        assert!(out.contains("_args"), "got: {out}");
    }

    #[test]
    fn expand_with_only_one_arg_treats_missing_ctx_as_none_branch() {
        // Single-arg fn — second param is absent, exercising `None => None`
        // in the ctx_arg match. Must still have a valid Result return.
        let item: ItemFn = parse_quote! {
            async fn host_info(args: A) -> anyhow::Result<O> {
                let _ = args;
                unimplemented!()
            }
        };
        // Expansion succeeds — ctx is synthesized into the thunk regardless.
        let out = expand(attr_ok(), item).unwrap().to_string();
        assert!(out.contains("HostInfo"));
    }

    #[test]
    fn expand_to_tokens_ok_returns_expansion() {
        let ts = expand_to_tokens(attr_ok(), ok_fn()).to_string();
        assert!(ts.contains("HostInfo"));
    }

    #[test]
    fn expand_to_tokens_err_returns_compile_error() {
        // Non-async fn → expand errors → expand_to_tokens flattens into a
        // compile_error invocation.
        let item: ItemFn = parse_quote! {
            fn host_info(args: A, ctx: &ToolCtx) -> anyhow::Result<O> { unimplemented!() }
        };
        let ts = expand_to_tokens(attr_ok(), item).to_string();
        assert!(ts.contains("compile_error"), "got: {ts}");
    }

    #[test]
    fn expand_handles_non_ident_args_pattern() {
        // Tuple-destructured args param: `(a, b): (u32, u32)` — Pat is not
        // Pat::Ident, exercising the `_ => true` branch in `needs_args_binding`
        // AND the `_ => quote!(__orca_args)` branch in `args_forward`.
        let item: ItemFn = parse_quote! {
            async fn host_info((a, b): (u32, u32), ctx: &ToolCtx) -> anyhow::Result<O> {
                let _ = (a, b, ctx);
                unimplemented!()
            }
        };
        let out = expand(attr_ok(), item).unwrap().to_string();
        assert!(out.contains("__orca_args"), "got: {out}");
    }

    #[test]
    fn extract_ok_ty_skips_non_type_generic_args() {
        // Result<'a, T> — the first generic argument is a lifetime, not a
        // type. `find_map` should skip it and pick T.
        let ret: ReturnType = parse_quote!(-> Result<'a, T>);
        let ty = extract_ok_ty(&ret).expect("ok type extracted");
        assert_eq!(quote!(#ty).to_string(), "T");
    }

    #[test]
    fn tool_attr_requires_description() {
        let err = parse_attr(quote!(domain = "x", verb = "y"))
            .err()
            .expect("missing description must be rejected");
        assert!(err.to_string().contains("description"), "got: {err}");
    }

    #[test]
    fn doc_comment_on_tool_fn_is_rejected() {
        let item: ItemFn = parse_quote! {
            #[doc = "x"]
            async fn host_info(args: A, ctx: &ToolCtx) -> anyhow::Result<O> {
                let _ = (args, ctx);
                unimplemented!()
            }
        };
        let Err(err) = expand(attr_ok(), item) else {
            panic!("doc comment must be rejected");
        };
        assert!(
            err.to_string()
                .contains("doc comments are not descriptions"),
            "got: {err}"
        );
    }

    #[test]
    fn doc_comment_on_endpoint_tool_fn_is_rejected() {
        let out = endpoint_tool::expand(
            quote! { domain = "d", verb = "v", description = "d" },
            quote! {
                #[doc = "x"]
                async fn t(client: Client) -> Result<()> { Ok(()) }
            },
        )
        .to_string();
        assert!(
            out.contains("doc comments are not descriptions"),
            "got: {out}"
        );
    }

    #[test]
    fn tool_attr_rejects_duplicate_description() {
        let err = parse_attr(quote!(
            domain = "x",
            verb = "y",
            description = "a",
            description = "b"
        ))
        .err()
        .expect("duplicate description must be rejected");
        assert!(err.to_string().contains("duplicate"), "got: {err}");
    }

    #[test]
    fn tool_attr_rejects_empty_description() {
        let err = parse_attr(quote!(domain = "x", verb = "y", description = "  "))
            .err()
            .expect("empty description must be rejected");
        assert!(err.to_string().contains("must not be empty"), "got: {err}");
    }

    #[test]
    fn expand_emits_attribute_description() {
        let attr = parse_attr(quote!(
            domain = "host",
            verb = "info",
            description = "Host facts."
        ))
        .unwrap();
        let item: ItemFn = parse_quote! {
            async fn host_info(args: A, ctx: &ToolCtx) -> anyhow::Result<O> {
                let _ = (args, ctx);
                unimplemented!()
            }
        };
        let out = expand(attr, item).unwrap().to_string();
        assert!(out.contains("\"Host facts.\""), "got: {out}");
    }

    // ── endpoint_tool ───────────────────────────────────────────────────────────

    #[test]
    fn endpoint_tool_generates_args_struct_and_wrapper() {
        let out = endpoint_tool::expand(
            quote! { domain = "home-assistant", verb = "entities", description = "List entities." },
            quote! {
                async fn ha_entities(client: Client, #[arg(long)] domain: Option<String>) -> Result<JsonAny> {
                    Ok(client.entity_list(domain.as_deref()).await?.into())
                }
            },
        )
        .to_string();
        // Args struct named from the fn, with the always-present endpoint field.
        assert!(out.contains("struct HaEntitiesArgs"), "got: {out}");
        assert!(out.contains("pub endpoint : String") || out.contains("pub endpoint: String"));
        // The extra param becomes a field carrying its forwarded #[arg] attr.
        assert!(out.contains("pub domain : Option") || out.contains("pub domain: Option"));
        // orca_struct(args) + orca_tool attrs are emitted (composed, not reimplemented).
        assert!(out.contains("orca_struct (args)") || out.contains("orca_struct(args)"));
        assert!(out.contains("orca_tool"));
        // The wrapper resolves the client and binds the arg.
        assert!(
            out.contains("make_client (& args . endpoint)")
                || out.contains("make_client(&args.endpoint)")
        );
        assert!(
            out.contains("let domain = args . domain") || out.contains("let domain = args.domain")
        );
        assert!(out.contains("List entities"));
    }

    #[test]
    fn endpoint_tool_honors_resolve_override() {
        let out = endpoint_tool::expand(
            quote! { domain = "d", verb = "v", description = "d", resolve = my_client },
            quote! {
                async fn t(client: C) -> Result<()> { Ok(()) }
            },
        )
        .to_string();
        assert!(
            out.contains("my_client (& args . endpoint)")
                || out.contains("my_client(&args.endpoint)")
        );
        // `resolve` is consumed, not forwarded to orca_tool.
        assert!(!out.contains("resolve ="), "got: {out}");
    }

    #[test]
    fn endpoint_tool_rejects_missing_client_param() {
        let out = endpoint_tool::expand(
            quote! { domain = "d", verb = "v", description = "d" },
            quote! { async fn t() -> Result<()> { Ok(()) } },
        )
        .to_string();
        assert!(out.contains("compile_error"), "got: {out}");
    }
}
