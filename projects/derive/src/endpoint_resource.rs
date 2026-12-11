//! `endpoint_resource!` and `#[endpoint_resource]` — generates the full
//! 5-verb REST surface for an endpoint-registry resource.
//!
//! See [[feedback-plugin-toolkit-max-power-min-boilerplate]].
//!
//! Both forms generate identical output:
//! - `pub struct EndpointRow { name, <fields>, enabled }`
//! - `pub mod endpoint_db { list, get, insert, update, upsert, remove }`
//! - Five `#[orca_tool]` async fns: `<plugin>.{list, detail, create, update, delete}`
//!
//! Table target:
//! - DEFAULT (no explicit `table:`) → SHARED mode: provider-tagged rows in the
//!   ONE core-migrated `endpoints` table; NO per-plugin `SchemaFragment`
//!   (core owns the table), reads scoped to this provider client-side, and
//!   Update/Delete keyed by the minted `id`.
//! - explicit `table:` (e.g. `managed_mounts`) → OWN-TABLE mode: the resource's
//!   own full-spec table + its `SchemaFragment` + `inventory::submit!` and its
//!   optional `lww` replication, keyed by `name`. Unchanged from before.
//!
//! `#[secret]` fields: excluded from `EndpointEntry` (stored only).
//! `Option<T>` + `#[secret]` fields: appear as `has_<name>: bool` in entry.

use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{ToTokens, format_ident, quote};
use syn::{
    Attribute, Ident, LitStr, Token, Type,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
};

pub(crate) struct EndpointField {
    pub(crate) secret: bool,
    /// True when storage type is `Option<T>`. `ty` holds the inner `T`.
    pub(crate) optional: bool,
    pub(crate) name: Ident,
    /// Inner type `T` (unwrapped from `Option<T>` when optional).
    pub(crate) ty: Type,
}

impl Parse for EndpointField {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let attrs: Vec<Attribute> = input.call(Attribute::parse_outer)?;
        let mut secret = false;
        for attr in &attrs {
            if attr.path().is_ident("secret") {
                secret = true;
            } else {
                return Err(syn::Error::new_spanned(
                    attr,
                    "endpoint_resource! field attributes: only `#[secret]` is recognised",
                ));
            }
        }
        let name: Ident = input.parse()?;
        let _: Token![:] = input.parse()?;
        let ty: Type = input.parse()?;
        let (optional, ty) = unwrap_option(ty);
        Ok(Self {
            secret,
            optional,
            name,
            ty,
        })
    }
}

/// Unwrap `Option<T>` → `(true, T)`, anything else → `(false, ty)`.
pub(crate) fn unwrap_option(ty: Type) -> (bool, Type) {
    if let Type::Path(ref tp) = ty
        && let Some(last) = tp.path.segments.last()
        && last.ident == "Option"
        && let syn::PathArguments::AngleBracketed(ref args) = last.arguments
        && let Some(syn::GenericArgument::Type(inner)) = args.args.first()
    {
        return (true, inner.clone());
    }
    (false, ty)
}

pub(crate) struct EndpointResource {
    pub(crate) plugin: LitStr,
    pub(crate) table: String,
    pub(crate) fields: Vec<EndpointField>,
    /// Crate path the macro emits against. Defaults to `::plugin_toolkit`;
    /// domain crates pass `crate = ::macro_runtime`.
    pub(crate) crate_path: syn::Path,
    /// Opt-in mesh replication: the name of the last-write-wins column (e.g.
    /// `"updated_at"`). When set, the macro adds that column, registers the
    /// table for mesh-wide eventually-consistent sync (a `ReplicatedRegistration`
    /// backed by `macro_runtime::replicate_table`), so the row converges
    /// fleet-wide instead of drifting per-host. `None` = local table (today's
    /// behaviour). Only core domain crates set this; thin plugins never do.
    pub(crate) lww: Option<String>,
    /// Shared-table mode (DEFAULT true when no explicit `table:` is given).
    /// In shared mode the generated CRUD writes PROVIDER-TAGGED rows into the
    /// ONE core-migrated `endpoints` table (`table` == `"endpoints"`) instead of
    /// a per-plugin `{plugin}_endpoints` table, and emits NO `SchemaFragment` /
    /// replication registration (core owns `endpoints`). This is the fix for
    /// subprocess plugins whose per-plugin `SchemaFragment` is process-local to
    /// the plugin binary and never reaches the daemon. When `false` (an explicit
    /// `table:` was passed, e.g. `managed_mounts`), the resource keeps its own
    /// full-spec table + `SchemaFragment` + (optional) replication, unchanged.
    pub(crate) shared: bool,
    /// Verbs whose generated `#[orca_tool]` (and its Args/Output types) are
    /// SUPPRESSED — the DB layer (`endpoint_db`, `EndpointRow`, `EndpointEntry`)
    /// is still emitted, only the tool surface is withheld. Two uses: hand-write
    /// a verb that must dispatch (e.g. `storage.mount.update{action}`) without
    /// colliding with the macro's CRUD verb, or retire a tool surface while its
    /// runtime table stays populatable in-process (e.g. `managed_mounts`).
    pub(crate) skip: std::collections::HashSet<String>,
    pub(crate) peer_writable: Vec<String>,
}

/// Split a `skip = "list, update"` value into a set of verb names.
pub(crate) fn parse_skip(raw: &str) -> std::collections::HashSet<String> {
    raw.split([',', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

impl Parse for EndpointResource {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut plugin: Option<LitStr> = None;
        let mut table: Option<String> = None;
        let mut fields: Option<Vec<EndpointField>> = None;
        let mut lww: Option<String> = None;
        let mut skip: std::collections::HashSet<String> = std::collections::HashSet::new();

        while !input.is_empty() {
            let key: Ident = input.parse()?;
            let _: Token![:] = input.parse()?;
            match key.to_string().as_str() {
                "plugin" => plugin = Some(input.parse()?),
                "table" => {
                    let s: LitStr = input.parse()?;
                    table = Some(s.value());
                }
                "lww" => {
                    let s: LitStr = input.parse()?;
                    lww = Some(s.value());
                }
                "skip" => {
                    let s: LitStr = input.parse()?;
                    skip = parse_skip(&s.value());
                }
                "fields" => {
                    let content;
                    syn::braced!(content in input);
                    let parsed: Punctuated<EndpointField, Token![,]> =
                        Punctuated::parse_terminated(&content)?;
                    fields = Some(parsed.into_iter().collect());
                }
                other => {
                    return Err(syn::Error::new(
                        key.span(),
                        format!(
                            "unknown key `{other}`; expected one of: plugin, table, lww, skip, fields"
                        ),
                    ));
                }
            }
            if input.is_empty() {
                break;
            }
            let _: Token![,] = input.parse()?;
        }

        let plugin = plugin
            .ok_or_else(|| syn::Error::new(Span::call_site(), "missing `plugin: \"...\"`"))?;
        let fields = fields
            .ok_or_else(|| syn::Error::new(Span::call_site(), "missing `fields: { ... }`"))?;
        // No explicit `table:` → shared mode targeting the core `endpoints` table.
        // An explicit `table:` opts the resource out onto its own full-spec table.
        let shared = table.is_none();
        let table = if shared {
            "endpoints".to_string()
        } else {
            table.expect("explicit table set when !shared")
        };
        Ok(Self {
            plugin,
            table,
            fields,
            shared,
            // Function-macro form (`endpoint_resource! { … }`) doesn't currently
            // accept a `crate = ::path` key — callers are plugin-side and
            // anchor to `::plugin_toolkit` unconditionally. Add a key here when
            // a domain-crate use of the function-form arises.
            crate_path: syn::parse_quote!(::plugin_toolkit),
            lww,
            skip,
            peer_writable: Vec::new(),
        })
    }
}

fn pascal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut cap = true;
    for c in s.chars() {
        if c == '_' || c == '-' || c == '.' {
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

fn sql_type_for(ty: &Type) -> syn::Result<&'static str> {
    let path = match ty {
        Type::Path(tp) => &tp.path,
        _ => {
            return Err(syn::Error::new_spanned(
                ty,
                "endpoint_resource!: field type must be a path (e.g. `String`)",
            ));
        }
    };
    let last = path
        .segments
        .last()
        .ok_or_else(|| syn::Error::new_spanned(ty, "endpoint_resource!: empty type path"))?;
    Ok(match last.ident.to_string().as_str() {
        "String" => "TEXT NOT NULL",
        "bool" => "INTEGER NOT NULL DEFAULT 0",
        "i64" | "u64" | "u32" | "i32" => "INTEGER NOT NULL DEFAULT 0",
        other => {
            return Err(syn::Error::new_spanned(
                ty,
                format!(
                    "endpoint_resource!: unsupported type `{other}`; supported: String, bool, i32/i64/u32/u64"
                ),
            ));
        }
    })
}

pub(crate) fn expand(input: EndpointResource) -> syn::Result<TokenStream2> {
    let plugin_str = input.plugin.value();
    let plugin_pascal = pascal(&plugin_str);
    let table = &input.table;
    // Shared mode: provider-tagged rows in the ONE core-migrated `endpoints`
    // table. Own-table mode (an explicit `table:`) keeps today's behaviour.
    let shared = input.shared;
    // In shared mode `token_id` and `insecure` map onto typed columns, other
    // non-secret fields persist in the JSON `config` column, and `#[secret]`
    // fields live only in the secrets store under `<plugin>.<name>.<field>`.
    let has_token_id = input.fields.iter().any(|f| f.name == "token_id");
    let has_insecure = input.fields.iter().any(|f| f.name == "insecure");
    let shared_secrets: Vec<&EndpointField> = if shared {
        input.fields.iter().filter(|f| f.secret).collect()
    } else {
        Vec::new()
    };
    let has_shared_secrets = !shared_secrets.is_empty();
    if shared {
        for f in input.fields.iter().filter(|f| !f.secret) {
            let n = f.name.to_string();
            if [
                "password",
                "passwd",
                "secret",
                "api_key",
                "apikey",
                "private_key",
                "credential",
            ]
            .iter()
            .any(|k| n.contains(k))
            {
                return Err(syn::Error::new(
                    f.name.span(),
                    "shared-mode field name looks like a secret; mark it #[secret] so it is not persisted in the replicated config column",
                ));
            }
        }
    }

    let entry_ident = format_ident!("EndpointEntry");
    let row_ident = format_ident!("EndpointRow");
    // The Rust ident is deliberately the same in every expansion (each lands in
    // its own module, and surrounding hand-written code refers to it by that
    // name), but every resource's entry has a DIFFERENT shape — so they all
    // claimed one `$defs` key and the spec described whichever linked first.
    // The schema name, unlike the ident, has to be unique per resource.
    let entry_schema_name = format!("{plugin_pascal}Entry");

    let list_args = format_ident!("{plugin_pascal}ListArgs");
    let list_output = format_ident!("{plugin_pascal}ListOutput");
    let detail_args = format_ident!("{plugin_pascal}DetailArgs");
    let detail_output = format_ident!("{plugin_pascal}DetailOutput");
    let create_args = format_ident!("{plugin_pascal}CreateArgs");
    let create_output = format_ident!("{plugin_pascal}CreateOutput");
    let update_args = format_ident!("{plugin_pascal}UpdateArgs");
    let update_output = format_ident!("{plugin_pascal}UpdateOutput");
    let delete_args = format_ident!("{plugin_pascal}DeleteArgs");
    let delete_output = format_ident!("{plugin_pascal}DeleteOutput");

    // Dotted sub-resource plugins (e.g. `storage.mount`) mangle to valid snake
    // idents for the generated fn names, matching the dotted domain the tool
    // registers under.
    let plugin_ident_str = plugin_str.replace(['-', '.'], "_");
    let list_fn = format_ident!("{}_list", plugin_ident_str);
    let detail_fn = format_ident!("{}_detail", plugin_ident_str);
    let create_fn = format_ident!("{}_create", plugin_ident_str);
    let update_fn = format_ident!("{}_update", plugin_ident_str);
    let delete_fn = format_ident!("{}_delete", plugin_ident_str);

    let field_idents: Vec<&Ident> = input.fields.iter().map(|f| &f.name).collect();
    // Column names (== field idents) as string literals, for the typed DbRow the
    // generated CRUD builds — every op now runs through core's connection.
    let field_names: Vec<String> = input.fields.iter().map(|f| f.name.to_string()).collect();

    // ── Row struct field declarations ────────────────────────────────────
    let row_field_decls: Vec<TokenStream2> = input
        .fields
        .iter()
        .map(|f| {
            let n = &f.name;
            let ty = &f.ty;
            if f.optional {
                quote! { pub #n: Option<#ty>, }
            } else {
                quote! { pub #n: #ty, }
            }
        })
        .collect();

    // ── Entry struct (public read side) ─────────────────────────────────
    // secret+non-optional → excluded
    // secret+optional     → has_<name>: bool
    // non-secret+optional → Option<T>
    // non-secret          → T
    let entry_field_decls: Vec<TokenStream2> = input
        .fields
        .iter()
        .filter_map(|f| {
            let n = &f.name;
            let ty = &f.ty;
            if f.secret && !f.optional {
                None
            } else if f.secret && f.optional {
                let has = format_ident!("has_{}", n);
                Some(quote! { pub #has: bool, })
            } else if f.optional {
                Some(quote! { pub #n: Option<#ty>, })
            } else {
                Some(quote! { pub #n: #ty, })
            }
        })
        .collect();

    let plugin_lit = LitStr::new(&plugin_str, Span::call_site());
    // Entry construction from a `row` binding.
    let entry_from_row: Vec<TokenStream2> = input
        .fields
        .iter()
        .filter_map(|f| {
            let n = &f.name;
            if f.secret && !f.optional {
                None
            } else if f.secret && f.optional && shared {
                let has = format_ident!("has_{}", n);
                let ns = LitStr::new(&n.to_string(), Span::call_site());
                let crate_path = &input.crate_path;
                Some(quote! {
                    #has: #crate_path::secrets::exists(#crate_path::secrets::scoped_name(
                        #plugin_lit, &row.name, #ns,
                    )?.as_str())?,
                })
            } else if f.secret && f.optional {
                let has = format_ident!("has_{}", n);
                Some(quote! { #has: row.#n.is_some(), })
            } else {
                Some(quote! { #n: row.#n.clone(), })
            }
        })
        .chain(std::iter::once(quote! { routes: row.routes.clone(), }))
        .collect();

    // A field named `id` parses as an `Id` in the CRUD args; the row keeps the
    // stored `String`.
    let is_uuid_id = |f: &EndpointField| f.name == "id";
    let arg_ty = |f: &EndpointField| -> TokenStream2 {
        if is_uuid_id(f) {
            let crate_path = &input.crate_path;
            quote! { #crate_path::id::Id }
        } else {
            f.ty.to_token_stream()
        }
    };

    // ── CreateArgs fields ────────────────────────────────────────────────
    let create_field_decls: Vec<TokenStream2> = input
        .fields
        .iter()
        .map(|f| {
            let n = &f.name;
            let ty = arg_ty(f);
            let alias = crate::snake_aliases::alias_attr(n);
            if f.optional {
                quote! { #[arg(long)] #alias pub #n: Option<#ty>, }
            } else {
                quote! { #[arg(long)] #alias pub #n: #ty, }
            }
        })
        .collect();

    // Row construction from create args (field types match directly).
    let create_row_fields: Vec<TokenStream2> = input
        .fields
        .iter()
        .map(|f| {
            let n = &f.name;
            match (is_uuid_id(f), f.optional) {
                (false, _) => quote! { #n: args.#n, },
                (true, false) => quote! { #n: ::std::string::String::from(args.#n), },
                (true, true) => {
                    quote! { #n: args.#n.map(::std::string::String::from), }
                }
            }
        })
        .collect();

    // ── UpdateArgs fields (all optional for PATCH) ───────────────────────
    let update_field_decls: Vec<TokenStream2> = input
        .fields
        .iter()
        .map(|f| {
            let n = &f.name;
            let ty = arg_ty(f);
            let alias = crate::snake_aliases::alias_attr(n);
            quote! { #[arg(long)] #alias pub #n: Option<#ty>, }
        })
        .collect();

    // Patch stanzas: optional storage fields wrap value in Some().
    let update_patch_stanzas: Vec<TokenStream2> = input
        .fields
        .iter()
        .map(|f| {
            let n = &f.name;
            let ns = n.to_string();
            let v = if is_uuid_id(f) {
                quote! { ::std::string::String::from(v) }
            } else {
                quote! { v }
            };
            if f.optional {
                quote! {
                    if let ::std::option::Option::Some(v) = args.#n {
                        row.#n = ::std::option::Option::Some(#v);
                        applied.push(#ns.to_string());
                    }
                }
            } else {
                quote! {
                    if let ::std::option::Option::Some(v) = args.#n {
                        row.#n = #v;
                        applied.push(#ns.to_string());
                    }
                }
            }
        })
        .collect();

    // ── SQL ───────────────────────────────────────────────────────────────
    let mut create_columns = String::from("name TEXT PRIMARY KEY,\n");
    for f in &input.fields {
        let base = sql_type_for(&f.ty)?;
        // Optional fields: drop NOT NULL / DEFAULT suffix → just TEXT or INTEGER
        let col_type = if f.optional {
            base.split(' ').next().unwrap_or(base)
        } else {
            base
        };
        create_columns.push_str(&format!("    {} {},\n", f.name, col_type));
    }
    // `routes` is a built-in column on every endpoint — the ordered set of
    // reachable paths (FQDN / LAN / Tailscale / …) the resolver falls through.
    // Stored as a JSON array of `plugin_toolkit::route::Route`.
    create_columns.push_str("    routes TEXT NOT NULL DEFAULT '[]',\n");
    create_columns.push_str("    enabled INTEGER NOT NULL DEFAULT 1,\n");
    // A delete is a PHYSICAL removal: the deletion propagates via the
    // command-log (`db::replication_ops`), not an in-row `deleted` column, so
    // there is no tombstone flag on the table itself. See remove() below.
    // `created_at` is the last column unless the macro-managed replication clock
    // column follows.
    let created_at_tail = if input.lww.is_some() { ",\n" } else { "\n" };
    create_columns.push_str(&format!(
        "    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')){created_at_tail}"
    ));
    // Opt-in replication clock: an INTEGER unix-millis column ([[time-values-in-milliseconds]])
    // the macro owns end to end — added here, stamped on every write in
    // `to_dbrow`, and never surfaced as a tool arg. The last-write-wins key the
    // mesh merge compares.
    if let Some(lww) = &input.lww {
        create_columns.push_str(&format!("    {lww} INTEGER NOT NULL DEFAULT 0\n"));
    }
    let create_table_sql = format!("CREATE TABLE IF NOT EXISTS {table} (\n    {create_columns});");

    // The registry table is still created via the `SchemaFragment` inventory
    // (see `create_table_sql` above). All runtime reads/writes now go through
    // core's connection via `endpoint_db`'s typed `DbOp`s — no per-op SQL is
    // generated here anymore.

    // Doc strings
    let plugin_str_lit = LitStr::new(&plugin_str, Span::call_site());
    let tool_id = |verb: &str| {
        LitStr::new(
            &crate::derived_tool_id(&format!("{plugin_str}.{verb}")),
            Span::call_site(),
        )
    };
    let (list_id, detail_id, create_id, update_id, delete_id) = (
        tool_id("list"),
        tool_id("detail"),
        tool_id("create"),
        tool_id("update"),
        tool_id("delete"),
    );
    let list_doc = LitStr::new(
        &format!("List registered {plugin_str} endpoints."),
        Span::call_site(),
    );
    let detail_doc = LitStr::new(
        &format!("Detail for a single {plugin_str} endpoint."),
        Span::call_site(),
    );
    let create_doc = LitStr::new(
        &format!(
            "[MUTATES STATE] Register a new {plugin_str} endpoint. Errors if `name` is already taken."
        ),
        Span::call_site(),
    );
    let update_doc = LitStr::new(
        &format!(
            "[MUTATES STATE] Modify an existing {plugin_str} endpoint. PATCH semantics — must already exist."
        ),
        Span::call_site(),
    );
    let delete_doc = LitStr::new(
        &format!("[MUTATES STATE] Remove a registered {plugin_str} endpoint. Idempotent."),
        Span::call_site(),
    );

    let crate_path = &input.crate_path;

    // ── Opt-in mesh replication ──────────────────────────────────────────────
    // When `lww` is set, register the table for mesh-wide eventually-consistent
    // sync: two free fns delegating to the generic column-list replicator plus a
    // `ReplicatedRegistration` the running engine walks. The column list mirrors
    // the CREATE TABLE order exactly (PK, declared fields, built-ins, lww). When
    // `lww` is None this is empty tokens — a plain local table, unchanged.
    // Token stamping the macro-managed clock column on every write; empty when
    // the table doesn't replicate. Spliced into `to_dbrow` so create/update/
    // upsert all advance the LWW clock without any caller involvement.
    // Canonical unix-millis wall clock ([[time-values-in-milliseconds]]), single-
    // sourced from `utils::time` and re-exported by both macro crate-paths
    // (`macro_runtime` / `plugin_toolkit`) as an always-available light seam.
    // Advances the lww clock to "now" on every live write.
    let now_millis = quote! { #crate_path::now_millis_since_epoch() };
    // On every live write (insert/update/upsert) a replicated row stamps the lww
    // clock. Empty tokens for non-replicated tables.
    let lww_stamp = if let Some(lww) = &input.lww {
        let lww_lit = LitStr::new(lww, Span::call_site());
        quote! {
            m.insert(
                ::std::string::String::from(#lww_lit),
                #crate_path::abi::DbValue::Int(#now_millis),
            );
        }
    } else {
        quote! {}
    };

    // Shared-mode resources never register per-plugin replication — the shared
    // `endpoints` table is registered once in core. Own-table replication is
    // still opt-in via `lww`.
    let replication = if let (false, Some(lww)) = (shared, &input.lww) {
        // The replicated column list mirrors CREATE TABLE order exactly: PK,
        // declared fields, built-ins, then the macro-managed clock column.
        let mut cols: Vec<String> = vec!["name".to_string()];
        cols.extend(input.fields.iter().map(|f| f.name.to_string()));
        cols.push("routes".to_string());
        cols.push("enabled".to_string());
        cols.push("created_at".to_string());
        cols.push(lww.clone());
        let col_literals: Vec<LitStr> = cols
            .iter()
            .map(|c| LitStr::new(c, Span::call_site()))
            .collect();
        let lww_lit = LitStr::new(lww, Span::call_site());
        let writable_literals: Vec<LitStr> = input
            .peer_writable
            .iter()
            .map(|c| LitStr::new(c, Span::call_site()))
            .collect();
        let mut keys = vec![LitStr::new("name", Span::call_site())];
        if input.fields.iter().any(|f| f.name == "id") {
            keys.push(LitStr::new("id", Span::call_site()));
        }
        let table_slug = table.replace('-', "_");
        let export_fn = format_ident!("__replicate_export_{}", table_slug);
        let merge_fn = format_ident!("__replicate_merge_{}", table_slug);
        quote! {
            // Free-form JSON at the replication boundary is intentional (the
            // bundle is heterogeneous per-table rows) — same justified allow the
            // `Replicated` derive carries on its generated impl.
            #[allow(clippy::disallowed_types)]
            fn #export_fn(
                conn: &#crate_path::rusqlite::Connection,
            ) -> #crate_path::anyhow::Result<#crate_path::serde_json::Value> {
                #crate_path::replicate_table::export_table(conn, #table, &[#(#col_literals),*], "name")
            }
            #[allow(clippy::disallowed_types)]
            fn #merge_fn(
                conn: &#crate_path::rusqlite::Connection,
                rows: #crate_path::serde_json::Value,
            ) -> #crate_path::anyhow::Result<usize> {
                #crate_path::replicate_table::merge_table(
                    conn, #table, &[#(#col_literals),*], "name", #lww_lit, &[#(#writable_literals),*], rows,
                )
            }
            #crate_path::inventory::submit! {
                #crate_path::ReplicatedRegistration {
                    name: #table,
                    export: #export_fn,
                    merge: #merge_fn,
                    keys: &[#(#keys),*],
                    peer_delete: ::std::option::Option::None,
                }
            }
        }
    } else {
        quote! {}
    };

    // ── Schema fragment (own-table mode only) ─────────────────────────────────
    // Shared-mode resources emit NO fragment: the daemon owns `endpoints` via
    // `apply_schema`. That is the whole fix — a per-plugin fragment is
    // process-local to a subprocess plugin binary and never reaches core.
    let schema_fragment = if shared {
        quote! {
            #crate_path::inventory::submit! {
                #crate_path::SharedEndpointProvider { plugin: #plugin_str_lit }
            }
        }
    } else {
        quote! {
            #crate_path::inventory::submit! {
                #crate_path::SchemaFragment { name: #table, sql: #create_table_sql }
            }
        }
    };

    // ── The `require` helper (identical in both modes) ────────────────────────
    let require_fn = quote! {
        /// Resolve a registered, enabled endpoint by name — the standard
        /// preamble every tool/client helper repeats. Errors if the endpoint
        /// is not registered or is disabled, so callers get the row directly.
        pub fn require(name: &str) -> Result<#row_ident> {
            use #crate_path::anyhow::{anyhow, bail};
            let row = get(name)?
                .ok_or_else(|| anyhow!(concat!(#plugin_str_lit, " endpoint '{}' not registered"), name))?;
            if !row.enabled {
                bail!(concat!(#plugin_str_lit, " endpoint '{}' is disabled"), name);
            }
            Ok(row)
        }
    };

    // ── endpoint_db module ────────────────────────────────────────────────────
    // Two shapes. Own-table mode keeps today's behaviour verbatim (keyed by
    // `name` on the plugin's own table). Shared mode writes PROVIDER-TAGGED rows
    // into `endpoints`, scopes reads to this provider client-side, and keys
    // Update/Delete by the row's minted `id`.
    let endpoint_db_mod = if !shared {
        quote! {
            pub mod endpoint_db {
                use super::#row_ident;
                use #crate_path::anyhow::Result;
                use #crate_path::abi::{DbOp, DbRow, DbValue};
                use #crate_path::runtime::{db_op, field_from_row, ToDbValue};

                const TABLE: &str = #table;

                fn to_dbrow(ep: &#row_ident) -> DbRow {
                    let mut m = DbRow::new();
                    m.insert(::std::string::String::from("name"), DbValue::Text(ep.name.clone()));
                    #( m.insert(
                        ::std::string::String::from(#field_names),
                        ToDbValue::to_dbvalue(&ep.#field_idents),
                    ); )*
                    m.insert(
                        ::std::string::String::from("routes"),
                        DbValue::Text(
                            #crate_path::serde_json::to_string(&ep.routes)
                                .unwrap_or_else(|_| ::std::string::String::from("[]")),
                        ),
                    );
                    m.insert(::std::string::String::from("enabled"), DbValue::Bool(ep.enabled));
                    #lww_stamp
                    m
                }

                fn from_dbrow(m: &DbRow) -> Result<#row_ident> {
                    Ok(#row_ident {
                        name: field_from_row(m, "name")?,
                        #( #field_idents: field_from_row(m, #field_names)?, )*
                        routes: {
                            let __json: ::std::string::String = field_from_row(m, "routes")?;
                            #crate_path::serde_json::from_str(&__json).unwrap_or_default()
                        },
                        enabled: field_from_row::<bool>(m, "enabled")?,
                    })
                }

                pub fn list() -> Result<::std::vec::Vec<#row_ident>> {
                    let reply = db_op(&DbOp::List {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                    })?;
                    reply.rows.iter().map(from_dbrow).collect()
                }

                pub fn get(name: &str) -> Result<::std::option::Option<#row_ident>> {
                    let reply = db_op(&DbOp::Get {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                        key_col: ::std::string::String::from("name"),
                        key: ::std::string::String::from(name),
                    })?;
                    match reply.rows.first() {
                        ::std::option::Option::Some(r) => Ok(::std::option::Option::Some(from_dbrow(r)?)),
                        ::std::option::Option::None => Ok(::std::option::Option::None),
                    }
                }

                #require_fn

                pub fn insert(ep: &#row_ident) -> Result<()> {
                    db_op(&DbOp::Insert {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                        row: to_dbrow(ep),
                    })?;
                    Ok(())
                }

                pub fn update(ep: &#row_ident) -> Result<bool> {
                    let reply = db_op(&DbOp::Update {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                        key_col: ::std::string::String::from("name"),
                        row: to_dbrow(ep),
                    })?;
                    Ok(reply.affected > 0)
                }

                pub fn upsert(ep: &#row_ident) -> Result<()> {
                    db_op(&DbOp::Upsert {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                        row: to_dbrow(ep),
                    })?;
                    Ok(())
                }

                pub fn remove(name: &str) -> Result<bool> {
                    let reply = db_op(&DbOp::Delete {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                        key_col: ::std::string::String::from("name"),
                        key: ::std::string::String::from(name),
                    })?;
                    Ok(reply.affected > 0)
                }
            }
        }
    } else {
        // Shared mode. `token_id` (if declared) ↔ `auth_principal`; `insecure`
        // (if declared) ↔ `insecure`; other non-secret fields ↔ `config`.
        let auth_principal_write = if has_token_id {
            quote! { ToDbValue::to_dbvalue(&ep.token_id) }
        } else {
            quote! { DbValue::Null }
        };
        let insecure_write = if has_insecure {
            quote! { ToDbValue::to_dbvalue(&ep.insecure) }
        } else {
            quote! { DbValue::Null }
        };
        // from_dbrow field reconstruction for the FULL EndpointRow.
        let from_row_fields: Vec<TokenStream2> = input
            .fields
            .iter()
            .map(|f| {
                let n = &f.name;
                if n == "token_id" {
                    quote! { #n: field_from_row(m, "auth_principal")?, }
                } else if n == "insecure" {
                    quote! { #n: field_from_row(m, "insecure")?, }
                } else if f.secret {
                    quote! { #n: ::std::default::Default::default(), }
                } else {
                    let ns = n.to_string();
                    quote! {
                        #n: match __cfg
                            .get(#ns)
                            .map(|v| #crate_path::serde_json::from_value(v.clone()))
                            .transpose()
                        {
                            ::std::result::Result::Ok(v) => v.unwrap_or_default(),
                            ::std::result::Result::Err(e) => {
                                #crate_path::tracing::warn!(
                                    target: "audit",
                                    provider = PROVIDER,
                                    field = #ns,
                                    "row config field does not decode, using the default: {e}"
                                );
                                ::std::default::Default::default()
                            }
                        },
                    }
                }
            })
            .collect();
        let config_fields: Vec<&EndpointField> = input
            .fields
            .iter()
            .filter(|f| !f.secret && f.name != "token_id" && f.name != "insecure")
            .collect();
        let config_idents: Vec<&Ident> = config_fields.iter().map(|f| &f.name).collect();
        let config_names: Vec<String> = config_fields.iter().map(|f| f.name.to_string()).collect();
        let store_stmts: Vec<TokenStream2> = shared_secrets
            .iter()
            .map(|f| {
                let n = &f.name;
                let ns = n.to_string();
                let set = quote! {
                    let v = v.to_string();
                    if !v.is_empty() {
                        #crate_path::secrets::set(
                            #crate_path::secrets::scoped_name(PROVIDER, &ep.name, #ns)?.as_str(),
                            &v,
                            ::std::option::Option::None,
                        )?;
                    }
                };
                if f.optional {
                    quote! { if let ::std::option::Option::Some(v) = &ep.#n { #set } }
                } else {
                    quote! { { let v = &ep.#n; #set } }
                }
            })
            .collect();
        let secret_names: Vec<String> = shared_secrets.iter().map(|f| f.name.to_string()).collect();
        let secret_fns = if has_shared_secrets {
            quote! {
                pub fn store_secrets(ep: &#row_ident) -> Result<()> {
                    #crate_path::runtime::validate_endpoint_name(&ep.name)?;
                    #( #store_stmts )*
                    Ok(())
                }

                fn remove_secrets(name: &str) -> Result<()> {
                    if #crate_path::runtime::validate_endpoint_name(name).is_err() {
                        return Ok(());
                    }
                    let mut first: ::std::option::Option<#crate_path::anyhow::Error> = ::std::option::Option::None;
                    #(
                        if let ::std::result::Result::Err(e) =
                            #crate_path::secrets::scoped_name(PROVIDER, name, #secret_names)
                                .and_then(|r| #crate_path::secrets::delete(r.as_str()))
                        {
                            first.get_or_insert(e);
                        }
                    )*
                    match first {
                        ::std::option::Option::Some(e) => ::std::result::Result::Err(e),
                        ::std::option::Option::None => Ok(()),
                    }
                }
            }
        } else {
            quote! {}
        };
        let remove_secrets_call = if has_shared_secrets {
            quote! { if reply.affected > 0 { remove_secrets(name)?; } }
        } else {
            quote! {}
        };
        quote! {
            pub mod endpoint_db {
                use super::#row_ident;
                use #crate_path::anyhow::Result;
                use #crate_path::abi::{DbOp, DbRow, DbValue};
                use #crate_path::runtime::{db_op, field_from_row, ToDbValue};

                const TABLE: &str = "endpoints";
                const PROVIDER: &str = #plugin_str_lit;

                // Build the thin, provider-tagged `endpoints` row. `id` is the
                // minted uuidv7 PK; `updated_at` is the LWW clock, stamped on
                // every live write. Secrets are never included here.
                #[allow(clippy::disallowed_types)]
                fn to_dbrow(ep: &#row_ident, id: &str) -> DbRow {
                    let mut m = DbRow::new();
                    m.insert(::std::string::String::from("id"), DbValue::Text(::std::string::String::from(id)));
                    m.insert(::std::string::String::from("provider"), DbValue::Text(::std::string::String::from(PROVIDER)));
                    m.insert(::std::string::String::from("name"), DbValue::Text(ep.name.clone()));
                    m.insert(
                        ::std::string::String::from("routes"),
                        DbValue::Text(
                            #crate_path::serde_json::to_string(&ep.routes)
                                .unwrap_or_else(|_| ::std::string::String::from("[]")),
                        ),
                    );
                    m.insert(::std::string::String::from("enabled"), DbValue::Bool(ep.enabled));
                    m.insert(::std::string::String::from("auth_principal"), #auth_principal_write);
                    m.insert(::std::string::String::from("insecure"), #insecure_write);
                    let mut __cfg = #crate_path::serde_json::Map::new();
                    #( __cfg.insert(
                        ::std::string::String::from(#config_names),
                        #crate_path::serde_json::to_value(&ep.#config_idents).unwrap_or_default(),
                    ); )*
                    m.insert(
                        ::std::string::String::from("config"),
                        DbValue::Text(#crate_path::serde_json::Value::Object(__cfg).to_string()),
                    );
                    m.insert(
                        ::std::string::String::from("updated_at"),
                        DbValue::Int(#crate_path::now_millis_since_epoch()),
                    );
                    m
                }

                #[allow(clippy::disallowed_types)]
                fn from_dbrow(m: &DbRow) -> Result<#row_ident> {
                    let __cfg: #crate_path::serde_json::Value = match field_from_row::<::std::option::Option<::std::string::String>>(m, "config")? {
                        ::std::option::Option::Some(raw) => #crate_path::serde_json::from_str(&raw)
                            .map_err(|e| #crate_path::anyhow::anyhow!("{PROVIDER} row has malformed config: {e}"))?,
                        ::std::option::Option::None => #crate_path::serde_json::Value::Null,
                    };
                    Ok(#row_ident {
                        name: field_from_row(m, "name")?,
                        #( #from_row_fields )*
                        routes: {
                            let __json: ::std::string::String = field_from_row(m, "routes")?;
                            #crate_path::serde_json::from_str(&__json).unwrap_or_default()
                        },
                        enabled: field_from_row::<bool>(m, "enabled")?,
                    })
                }

                // True when a returned `endpoints` row belongs to THIS provider —
                // the client-side scoping that lets every plugin share the table.
                fn is_ours(r: &DbRow) -> bool {
                    field_from_row::<::std::string::String>(r, "provider")
                        .map(|p| p == PROVIDER)
                        .unwrap_or(false)
                }

                // Resolve the minted `id` PK for a (provider, name) pair.
                fn resolve_id(name: &str) -> Result<::std::option::Option<::std::string::String>> {
                    let reply = db_op(&DbOp::List {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                    })?;
                    for r in &reply.rows {
                        if is_ours(r)
                            && field_from_row::<::std::string::String>(r, "name")? == name
                        {
                            return Ok(::std::option::Option::Some(field_from_row(r, "id")?));
                        }
                    }
                    Ok(::std::option::Option::None)
                }

                /// The `(id, name)` of the row whose id or name is `key`, found
                /// without decoding its config so a corrupt row stays removable.
                pub fn find_key(
                    key: &str,
                ) -> Result<::std::option::Option<(::std::string::String, ::std::string::String)>> {
                    let reply = db_op(&DbOp::List {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                    })?;
                    for r in reply.rows.iter().filter(|r| is_ours(r)) {
                        let id: ::std::string::String = field_from_row(r, "id")?;
                        let name: ::std::string::String = field_from_row(r, "name")?;
                        if id == key || name == key {
                            return Ok(::std::option::Option::Some((id, name)));
                        }
                    }
                    Ok(::std::option::Option::None)
                }

                // A row that cannot be decoded is reported and left out of a
                // listing so it cannot hide its siblings.
                fn skip_undecodable<T>(r: &DbRow, decoded: Result<T>) -> ::std::option::Option<T> {
                    match decoded {
                        ::std::result::Result::Ok(v) => ::std::option::Option::Some(v),
                        ::std::result::Result::Err(e) => {
                            #crate_path::tracing::warn!(
                                target: "audit",
                                provider = PROVIDER,
                                id = ?field_from_row::<::std::string::String>(r, "id").ok(),
                                "skipping a row that does not decode: {e}"
                            );
                            ::std::option::Option::None
                        }
                    }
                }

                pub fn list() -> Result<::std::vec::Vec<#row_ident>> {
                    let reply = db_op(&DbOp::List {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                    })?;
                    Ok(reply
                        .rows
                        .iter()
                        .filter(|r| is_ours(r))
                        .filter_map(|r| skip_undecodable(r, from_dbrow(r)))
                        .collect())
                }

                pub fn get(name: &str) -> Result<::std::option::Option<#row_ident>> {
                    let reply = db_op(&DbOp::List {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                    })?;
                    for r in &reply.rows {
                        if is_ours(r)
                            && field_from_row::<::std::string::String>(r, "name")? == name
                        {
                            return Ok(::std::option::Option::Some(from_dbrow(r)?));
                        }
                    }
                    Ok(::std::option::Option::None)
                }

                /// Every row paired with its minted `id`.
                pub fn list_with_ids() -> Result<::std::vec::Vec<(::std::string::String, #row_ident)>> {
                    let reply = db_op(&DbOp::List {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                    })?;
                    Ok(reply
                        .rows
                        .iter()
                        .filter(|r| is_ours(r))
                        .filter_map(|r| {
                            let decoded = field_from_row::<::std::string::String>(r, "id")
                                .and_then(|id| Ok((id, from_dbrow(r)?)));
                            skip_undecodable(r, decoded)
                        })
                        .collect())
                }

                pub fn get_by_id(id: &str) -> Result<::std::option::Option<#row_ident>> {
                    let reply = db_op(&DbOp::Get {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                        key_col: ::std::string::String::from("id"),
                        key: ::std::string::String::from(id),
                    })?;
                    reply.rows.iter().find(|r| is_ours(r)).map(from_dbrow).transpose()
                }

                #require_fn

                pub fn insert(ep: &#row_ident) -> Result<()> {
                    let id = #crate_path::mint_uuidv7();
                    db_op(&DbOp::Insert {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                        row: to_dbrow(ep, &id),
                    })?;
                    Ok(())
                }

                pub fn update(ep: &#row_ident) -> Result<bool> {
                    let id = match resolve_id(&ep.name)? {
                        ::std::option::Option::Some(id) => id,
                        ::std::option::Option::None => return Ok(false),
                    };
                    let reply = db_op(&DbOp::Update {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                        key_col: ::std::string::String::from("id"),
                        row: to_dbrow(ep, &id),
                    })?;
                    Ok(reply.affected > 0)
                }

                pub fn upsert(ep: &#row_ident) -> Result<()> {
                    if get(&ep.name)?.is_some() {
                        update(ep)?;
                    } else {
                        insert(ep)?;
                    }
                    Ok(())
                }

                pub fn remove(name: &str) -> Result<bool> {
                    let id = match resolve_id(name)? {
                        ::std::option::Option::Some(id) => id,
                        ::std::option::Option::None => return Ok(false),
                    };
                    let reply = db_op(&DbOp::Delete {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                        key_col: ::std::string::String::from("id"),
                        key: id,
                    })?;
                    #remove_secrets_call
                    Ok(reply.affected > 0)
                }

                #secret_fns
            }
        }
    };

    // `#[serde(crate = "...")]` / `#[schemars(crate = "...")]` take a string
    // literal, so stringify the path tokens once and reuse.
    let crate_path_str = crate_path.to_token_stream().to_string().replace(' ', "");
    let serde_path_str = format!("{crate_path_str}::serde");
    let schemars_path_str = format!("{crate_path_str}::schemars");

    // ── Per-verb tool blocks (Args + Output + `#[orca_tool]` fn) ──────────────
    // Each is withheld when its verb is in `skip`, so the DB layer stays but a
    // hand-written tool can own the canonical name without a mangled collision
    // (e.g. `storage.mount.update{action}`), or a tool surface is retired while
    // its in-process table stays populatable (e.g. `managed_mounts`).
    let skip = &input.skip;
    let (create_validate, create_store, update_store) = if has_shared_secrets {
        (
            quote! { #crate_path::runtime::validate_endpoint_name(&args.name)?; },
            quote! {
                if let ::std::result::Result::Err(e) = endpoint_db::store_secrets(&row) {
                    let _ = endpoint_db::remove(&row.name);
                    return ::std::result::Result::Err(e);
                }
            },
            quote! { endpoint_db::store_secrets(&row)?; },
        )
    } else {
        (quote! {}, quote! {}, quote! {})
    };

    let list_tool = if skip.contains("list") {
        quote! {}
    } else {
        quote! {
            // ── list ─────────────────────────────────────────────────────────
            #[derive(#crate_path::clap::Args, #crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema, Default)]
            #[serde(crate = #serde_path_str)]
            #[schemars(crate = #schemars_path_str)]
            #[serde(rename_all = "camelCase", default)]
            pub struct #list_args {
                // NB: bare `Option` (not fully-qualified) so clap's derive recognises
                // this as an optional arg and unwraps to `u32` for value-parser inference.
                #[arg(long)]
                #[schemars(description = "Max endpoints to return this page (clamped to [1, 200]; default 50).")]
                #[arg(help = "Max endpoints to return this page (clamped to [1, 200]; default 50)")]
                pub limit: Option<u32>,
                #[arg(long)]
                #[schemars(description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page.")]
                #[arg(help = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page.")]
                pub cursor: Option<String>,
            }

            #[derive(#crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema, Default)]
            #[serde(crate = #serde_path_str)]
            #[schemars(crate = #schemars_path_str)]
            #[serde(rename_all = "camelCase", default)]
            pub struct #list_output {
                pub endpoints: ::std::vec::Vec<#entry_ident>,
                #[serde(skip_serializing_if = "::std::option::Option::is_none")]
                #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
                pub next_cursor: ::std::option::Option<::std::string::String>,
                #[serde(skip_serializing_if = "::std::option::Option::is_none")]
                #[schemars(description = "Total endpoints across all pages.")]
                pub total: ::std::option::Option<u64>,
            }

            #[#crate_path::derive::orca_tool(domain = #plugin_str_lit, verb = "list", id = #list_id, description = #list_doc)]
            async fn #list_fn(args: #list_args, _ctx: &#crate_path::contract::ToolCtx) -> #crate_path::anyhow::Result<#list_output> {
                let mut endpoints: ::std::vec::Vec<#entry_ident> = endpoint_db::list()?
                    .into_iter()
                    .map(|row| -> #crate_path::anyhow::Result<#entry_ident> { Ok(#entry_ident {
                        name: row.name.clone(),
                        #( #entry_from_row )*
                        enabled: row.enabled,
                    }) })
                    .collect::<#crate_path::anyhow::Result<_>>()?;
                // Stable, deterministic order so offset cursors are consistent across pages.
                endpoints.sort_by(|a, b| a.name.cmp(&b.name));
                let params = #crate_path::contract::paging::PageParams { limit: args.limit, cursor: args.cursor };
                let page = #crate_path::contract::paging::Page::from_slice(endpoints, &params);
                Ok(#list_output {
                    endpoints: page.items,
                    next_cursor: page.next_cursor,
                    total: page.total,
                })
            }
        }
    };

    let detail_tool = if skip.contains("detail") {
        quote! {}
    } else {
        quote! {
            // ── detail ───────────────────────────────────────────────────────
            #[derive(#crate_path::clap::Args, #crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema)]
            #[serde(crate = #serde_path_str)]
            #[schemars(crate = #schemars_path_str)]
            #[serde(rename_all = "camelCase")]
            pub struct #detail_args { #[arg(long)] pub name: ::std::string::String }

            #[derive(#crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema)]
            #[serde(crate = #serde_path_str)]
            #[schemars(crate = #schemars_path_str)]
            #[serde(rename_all = "camelCase")]
            pub struct #detail_output { pub endpoint: #entry_ident }

            #[#crate_path::derive::orca_tool(domain = #plugin_str_lit, verb = "detail", id = #detail_id, description = #detail_doc)]
            async fn #detail_fn(args: #detail_args, _ctx: &#crate_path::contract::ToolCtx) -> #crate_path::anyhow::Result<#detail_output> {
                let row = endpoint_db::get(&args.name)?
                    .ok_or_else(|| #crate_path::runtime::missing_row_error(#plugin_str_lit, &args.name))?;
                Ok(#detail_output { endpoint: #entry_ident {
                    name: row.name.clone(),
                    #( #entry_from_row )*
                    enabled: row.enabled,
                }})
            }
        }
    };

    let create_tool = if skip.contains("create") {
        quote! {}
    } else {
        quote! {
            // ── create ───────────────────────────────────────────────────────
            #[derive(#crate_path::clap::Args, #crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema)]
            #[serde(crate = #serde_path_str)]
            #[schemars(crate = #schemars_path_str)]
            #[serde(rename_all = "camelCase")]
            pub struct #create_args {
                #[arg(long)] pub name: ::std::string::String,
                #( #create_field_decls )*
                // Bare `Vec` + explicit `Append`: clap's derive only recognises a
                // multi-value arg from a literal `Vec<…>` field type, and a
                // fully-qualified `::std::vec::Vec` silently degrades it to a scalar.
                #[arg(
                    long = "route",
                    value_parser = #crate_path::route::parse_route,
                    action = #crate_path::clap::ArgAction::Append,
                )]
                #[serde(default)]
                #[schemars(description = "Reachable path(s), tried in order. Repeatable: `--route kind=url` or a JSON object. e.g. `--route lan=http://10.0.0.5:8989`.")]
                #[arg(help = "Reachable path(s), tried in order. Repeatable: `--route kind=url` or a JSON object. e.g. `--route lan=http://10.0.0.5:8989`.")]
                pub routes: Vec<#crate_path::route::Route>,
            }

            #[derive(#crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema)]
            #[serde(crate = #serde_path_str)]
            #[schemars(crate = #schemars_path_str)]
            #[serde(rename_all = "camelCase")]
            pub struct #create_output { pub endpoint: #entry_ident }

            #[#crate_path::derive::orca_tool(domain = #plugin_str_lit, verb = "create", id = #create_id, description = #create_doc)]
            async fn #create_fn(args: #create_args, _ctx: &#crate_path::contract::ToolCtx) -> #crate_path::anyhow::Result<#create_output> {
                #create_validate
                let row = #row_ident {
                    name: args.name.clone(),
                    #( #create_row_fields )*
                    routes: #crate_path::route::Routes::from(args.routes),
                    enabled: true,
                };
                endpoint_db::insert(&row)
                    .map_err(|e| #crate_path::runtime::map_insert_conflict(e, #plugin_str_lit, &row.name))?;
                #create_store
                Ok(#create_output { endpoint: #entry_ident {
                    name: row.name.clone(),
                    #( #entry_from_row )*
                    enabled: row.enabled,
                }})
            }
        }
    };

    let update_tool = if skip.contains("update") {
        quote! {}
    } else {
        quote! {
            // ── update ───────────────────────────────────────────────────────
            #[derive(#crate_path::clap::Args, #crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema, Default)]
            #[serde(crate = #serde_path_str)]
            #[schemars(crate = #schemars_path_str)]
            #[serde(rename_all = "camelCase", default)]
            pub struct #update_args {
                #[arg(long)] pub name: ::std::string::String,
                #( #update_field_decls )*
                #[arg(
                    long = "route",
                    value_parser = #crate_path::route::parse_route,
                    action = #crate_path::clap::ArgAction::Append,
                )]
                #[serde(default)]
                #[schemars(description = "Replace the reachable-path set. Repeatable: `--route kind=url` or a JSON object. Omit to leave routes unchanged.")]
                #[arg(help = "Replace the reachable-path set. Repeatable: `--route kind=url` or a JSON object. Omit to leave routes unchanged.")]
                pub routes: Vec<#crate_path::route::Route>,
                #[arg(long)] pub enabled: Option<bool>,
            }

            #[derive(#crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema)]
            #[serde(crate = #serde_path_str)]
            #[schemars(crate = #schemars_path_str)]
            #[serde(rename_all = "camelCase")]
            pub struct #update_output {
                pub endpoint: #entry_ident,
                pub applied: ::std::vec::Vec<::std::string::String>,
            }

            #[#crate_path::derive::orca_tool(domain = #plugin_str_lit, verb = "update", id = #update_id, description = #update_doc)]
            async fn #update_fn(args: #update_args, _ctx: &#crate_path::contract::ToolCtx) -> #crate_path::anyhow::Result<#update_output> {
                #create_validate
                let mut row = endpoint_db::get(&args.name)?
                    .ok_or_else(|| #crate_path::runtime::missing_row_error(#plugin_str_lit, &args.name))?;
                let mut applied: ::std::vec::Vec<::std::string::String> = ::std::vec::Vec::new();
                #( #update_patch_stanzas )*
                if !args.routes.is_empty() {
                    row.routes = #crate_path::route::Routes::from(args.routes);
                    applied.push("routes".to_string());
                }
                if let ::std::option::Option::Some(v) = args.enabled {
                    row.enabled = v;
                    applied.push("enabled".to_string());
                }
                if applied.is_empty() {
                    #crate_path::anyhow::bail!("no fields to update; pass at least one flag");
                }
                let changed = endpoint_db::update(&row)?;
                if !changed { #crate_path::anyhow::bail!("update reported no row change for `{}`", row.name); }
                #update_store
                Ok(#update_output {
                    endpoint: #entry_ident {
                        name: row.name.clone(),
                        #( #entry_from_row )*
                        enabled: row.enabled,
                    },
                    applied,
                })
            }
        }
    };

    let delete_tool = if skip.contains("delete") {
        quote! {}
    } else {
        quote! {
            // ── delete ───────────────────────────────────────────────────────
            #[derive(#crate_path::clap::Args, #crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema)]
            #[serde(crate = #serde_path_str)]
            #[schemars(crate = #schemars_path_str)]
            #[serde(rename_all = "camelCase")]
            pub struct #delete_args { #[arg(long)] pub name: ::std::string::String }

            #[derive(#crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema)]
            #[serde(crate = #serde_path_str)]
            #[schemars(crate = #schemars_path_str)]
            #[serde(rename_all = "camelCase")]
            pub struct #delete_output { pub name: ::std::string::String, pub changed: bool }

            #[#crate_path::derive::orca_tool(domain = #plugin_str_lit, verb = "delete", id = #delete_id, description = #delete_doc)]
            async fn #delete_fn(args: #delete_args, _ctx: &#crate_path::contract::ToolCtx) -> #crate_path::anyhow::Result<#delete_output> {
                let changed = endpoint_db::remove(&args.name)?;
                Ok(#delete_output { name: args.name, changed })
            }
        }
    };

    let expanded = quote! {
        // ── Row struct ───────────────────────────────────────────────────
        #[derive(Debug, Clone)]
        pub struct #row_ident {
            pub name: ::std::string::String,
            #( #row_field_decls )*
            pub routes: #crate_path::route::Routes,
            pub enabled: bool,
        }

        // ── Schema fragment ──────────────────────────────────────────────
        // Own-table mode only. In shared mode the daemon owns the `endpoints`
        // table via `apply_schema` (empty tokens here), which is the whole fix
        // for subprocess plugins whose per-plugin fragment never reaches core.
        #schema_fragment

        // ── Opt-in mesh replication registration ──────────────────────────
        // Own-table mode only (empty unless `lww` is set). In shared mode the
        // `endpoints` table's replication is registered ONCE in core, not per
        // plugin — so this is empty tokens for a shared resource.
        #replication

        // ── DB CRUD module ───────────────────────────────────────────────
        // Every op runs through core's single pooled connection via
        // `runtime::db_op` (typed [`DbOp`]). The plugin NEVER opens its own
        // connection — that second connection raced the daemon's on the WAL/shm
        // index (SQLITE_IOERR_SHMOPEN 5898). The registry table is core-migrated
        // and owned by name, so ops carry an empty namespace + the literal table.
        #endpoint_db_mod

        // ── Public-side entry (no secrets) ───────────────────────────────
        #[derive(#crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema, Debug, Clone)]
        #[serde(crate = #serde_path_str)]
        #[schemars(crate = #schemars_path_str)]
        #[schemars(rename = #entry_schema_name)]
        #[serde(rename_all = "camelCase")]
        pub struct #entry_ident {
            pub name: ::std::string::String,
            #( #entry_field_decls )*
            pub routes: #crate_path::route::Routes,
            pub enabled: bool,
        }

        // ── Generated tool surface (verbs in `skip` are withheld) ─────────
        #list_tool
        #detail_tool
        #create_tool
        #update_tool
        #delete_tool
    };

    Ok(expanded)
}
