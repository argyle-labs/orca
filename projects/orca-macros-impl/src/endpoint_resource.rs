use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{ToTokens, format_ident, quote};
use std::fmt::Write as _;
use syn::{
    Attribute, Ident, LitStr, Token, Type,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
};

pub(crate) struct EndpointField {
    pub(crate) secret: bool,
    pub(crate) column_default: Option<String>,
    pub(crate) optional: bool,
    pub(crate) name: Ident,
    pub(crate) ty: Type,
}

impl Parse for EndpointField {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let attrs: Vec<Attribute> = input.call(Attribute::parse_outer)?;
        let mut secret = false;
        let mut column_default = None;
        for attr in &attrs {
            if attr.path().is_ident("secret") {
                secret = true;
            } else if attr.path().is_ident("column_default") {
                column_default = Some(parse_column_default(attr)?);
            } else {
                return Err(syn::Error::new_spanned(
                    attr,
                    "endpoint_resource! field attributes: only `#[secret]` and `#[column_default]` are recognised",
                ));
            }
        }
        let name: Ident = input.parse()?;
        let _: Token![:] = input.parse()?;
        let ty: Type = input.parse()?;
        let (optional, ty) = unwrap_option(ty);
        Ok(Self {
            secret,
            column_default,
            optional,
            name,
            ty,
        })
    }
}

pub(crate) fn parse_column_default(attr: &Attribute) -> syn::Result<String> {
    let syn::Meta::NameValue(nv) = &attr.meta else {
        return Err(syn::Error::new_spanned(
            attr,
            "expected `#[column_default = \"<sql literal>\"]`",
        ));
    };
    let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(val),
        ..
    }) = &nv.value
    else {
        return Err(syn::Error::new_spanned(
            &nv.value,
            "expected string literal",
        ));
    };
    Ok(val.value())
}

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
    pub(crate) crate_path: syn::Path,
    pub(crate) lww: Option<String>,
    pub(crate) consistent: Option<crate::replicated::ConsistentAttr>,
    pub(crate) shared: bool,
    pub(crate) skip: std::collections::HashSet<String>,
    pub(crate) peer_writable: Vec<String>,
    pub(crate) base: String,
}

pub(crate) fn parse_skip(raw: &str) -> std::collections::HashSet<String> {
    raw.split([',', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

impl Parse for EndpointResource {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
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
        let shared = table.is_none();
        let table = table.unwrap_or_else(|| "endpoints".to_owned());
        Ok(Self {
            plugin,
            table,
            fields,
            shared,
            crate_path: syn::parse_quote!(::plugin_toolkit),
            lww,
            consistent: None,
            skip,
            peer_writable: Vec::new(),
            base: "Endpoint".to_owned(),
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
    let Type::Path(tp) = ty else {
        return Err(syn::Error::new_spanned(
            ty,
            "endpoint_resource!: field type must be a path (e.g. `String`)",
        ));
    };
    let path = &tp.path;
    let last = path
        .segments
        .last()
        .ok_or_else(|| syn::Error::new_spanned(ty, "endpoint_resource!: empty type path"))?;
    Ok(match last.ident.to_string().as_str() {
        "String" => "TEXT NOT NULL",
        "bool" | "i64" | "u64" | "u32" | "i32" => "INTEGER NOT NULL DEFAULT 0",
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

const SECRET_LOOKING_NAMES: [&str; 7] = [
    "password",
    "passwd",
    "secret",
    "api_key",
    "apikey",
    "private_key",
    "credential",
];

struct CrudTool {
    args: Ident,
    output: Ident,
    fn_ident: Ident,
    id: LitStr,
    doc: LitStr,
}

struct SecretHooks {
    create_validate: TokenStream2,
    create_store: TokenStream2,
    update_store: TokenStream2,
}

struct Generator<'a> {
    input: &'a EndpointResource,
    crate_path: &'a syn::Path,
    plugin_str: String,
    plugin_lit: LitStr,
    entry_ident: Ident,
    row_ident: Ident,
    serde_path_str: String,
    schemars_path_str: String,
}

fn shared_field_is_marked(f: &EndpointField) -> syn::Result<()> {
    let n = f.name.to_string();
    if SECRET_LOOKING_NAMES.iter().any(|k| n.contains(k)) {
        return Err(syn::Error::new(
            f.name.span(),
            "shared-mode field name looks like a secret; mark it #[secret] so it is not persisted in the replicated config column",
        ));
    }
    Ok(())
}

impl<'a> Generator<'a> {
    fn new(input: &'a EndpointResource) -> Self {
        let plugin_str = input.plugin.value();
        let crate_path_str = input
            .crate_path
            .to_token_stream()
            .to_string()
            .replace(' ', "");
        Self {
            input,
            crate_path: &input.crate_path,
            plugin_lit: LitStr::new(&plugin_str, Span::call_site()),
            plugin_str,
            entry_ident: format_ident!("{}Entry", input.base),
            row_ident: format_ident!("{}Row", input.base),
            serde_path_str: format!("{crate_path_str}::serde"),
            schemars_path_str: format!("{crate_path_str}::schemars"),
        }
    }

    fn reject_unmarked_shared_secrets(&self) -> syn::Result<()> {
        if !self.input.shared {
            return Ok(());
        }
        self.input
            .fields
            .iter()
            .filter(|f| !f.secret)
            .try_for_each(shared_field_is_marked)
    }

    fn shared_secrets(&self) -> Vec<&'a EndpointField> {
        if self.input.shared {
            self.input.fields.iter().filter(|f| f.secret).collect()
        } else {
            Vec::new()
        }
    }

    fn has_shared_secrets(&self) -> bool {
        self.input.shared && self.input.fields.iter().any(|f| f.secret)
    }

    fn crud_tool(&self, verb: &str, doc: &str) -> CrudTool {
        let pascal_plugin = pascal(&self.plugin_str);
        let pascal_verb = pascal(verb);
        let plugin_ident_str = self.plugin_str.replace(['-', '.'], "_");
        CrudTool {
            args: format_ident!("{pascal_plugin}{pascal_verb}Args"),
            output: format_ident!("{pascal_plugin}{pascal_verb}Output"),
            fn_ident: format_ident!("{}_{}", plugin_ident_str, verb),
            id: LitStr::new(
                &crate::derived_tool_id(&format!("{}.{verb}", self.plugin_str)),
                Span::call_site(),
            ),
            doc: LitStr::new(doc, Span::call_site()),
        }
    }

    fn row_field_decls(&self) -> Vec<TokenStream2> {
        self.input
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
            .collect()
    }

    fn entry_field_decls(&self) -> Vec<TokenStream2> {
        self.input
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
            .collect()
    }

    fn entry_from_row_field(&self, f: &EndpointField) -> Option<TokenStream2> {
        let n = &f.name;
        let crate_path = self.crate_path;
        let plugin_lit = &self.plugin_lit;
        if f.secret && !f.optional {
            None
        } else if f.secret && f.optional && self.input.shared {
            let has = format_ident!("has_{}", n);
            let ns = LitStr::new(&n.to_string(), Span::call_site());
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
    }

    fn entry_from_row(&self) -> Vec<TokenStream2> {
        self.input
            .fields
            .iter()
            .filter_map(|f| self.entry_from_row_field(f))
            .chain(std::iter::once(quote! { routes: row.routes.clone(), }))
            .collect()
    }

    fn arg_ty(&self, f: &EndpointField) -> TokenStream2 {
        if is_uuid_id(f) {
            let crate_path = self.crate_path;
            quote! { #crate_path::id::Id }
        } else {
            f.ty.to_token_stream()
        }
    }

    fn create_field_decls(&self) -> Vec<TokenStream2> {
        self.input
            .fields
            .iter()
            .map(|f| {
                let n = &f.name;
                let ty = self.arg_ty(f);
                let alias = crate::snake_aliases::alias_attr(n);
                if f.optional {
                    quote! { #[arg(long)] #alias pub #n: Option<#ty>, }
                } else {
                    quote! { #[arg(long)] #alias pub #n: #ty, }
                }
            })
            .collect()
    }

    fn create_row_fields(&self) -> Vec<TokenStream2> {
        self.input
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
            .collect()
    }

    fn update_field_decls(&self) -> Vec<TokenStream2> {
        self.input
            .fields
            .iter()
            .map(|f| {
                let n = &f.name;
                let ty = self.arg_ty(f);
                let alias = crate::snake_aliases::alias_attr(n);
                quote! { #[arg(long)] #alias pub #n: Option<#ty>, }
            })
            .collect()
    }

    fn update_patch_stanzas(&self) -> Vec<TokenStream2> {
        self.input.fields.iter().map(update_patch_stanza).collect()
    }

    fn create_table_sql(&self) -> syn::Result<String> {
        let input = self.input;
        let mut create_columns = String::from("name TEXT PRIMARY KEY,\n");
        for f in &input.fields {
            let base = sql_type_for(&f.ty)?;
            let col_type = match (&f.column_default, f.optional) {
                (_, true) => base.split(' ').next().unwrap_or(base).to_owned(),
                (Some(default), false) => format!("{base} DEFAULT {default}"),
                (None, false) => base.to_owned(),
            };
            _ = writeln!(create_columns, "    {} {},", f.name, col_type);
        }
        create_columns.push_str("    routes TEXT NOT NULL DEFAULT '[]',\n");
        create_columns.push_str("    enabled INTEGER NOT NULL DEFAULT 1,\n");
        let created_at_tail = if input.lww.is_some() { ",\n" } else { "\n" };
        _ = write!(
            create_columns,
            "    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')){created_at_tail}"
        );
        if let Some(lww) = &input.lww {
            _ = writeln!(create_columns, "    {lww} INTEGER NOT NULL DEFAULT 0");
        }
        Ok(format!(
            "CREATE TABLE IF NOT EXISTS {} (\n    {create_columns});",
            input.table
        ))
    }

    fn lww_stamp(&self) -> TokenStream2 {
        let crate_path = self.crate_path;
        self.input.lww.as_ref().map_or_else(
            || quote! {},
            |lww| {
                let lww_lit = LitStr::new(lww, Span::call_site());
                quote! {
                    m.insert(
                        ::std::string::String::from(#lww_lit),
                        #crate_path::abi::DbValue::Int(#crate_path::now_millis_since_epoch()),
                    );
                }
            },
        )
    }

    fn consistent_replication(
        &self,
        cfg: &crate::replicated::ConsistentAttr,
    ) -> syn::Result<TokenStream2> {
        let columns: Vec<String> = std::iter::once("name".to_owned())
            .chain(self.input.fields.iter().map(|f| f.name.to_string()))
            .chain(["routes", "enabled", "created_at"].map(str::to_owned))
            .collect();
        let hooks = crate::replicated::Hooks {
            verify: crate::replicated::optional(cfg.verify.as_ref()),
            admit: crate::replicated::optional(cfg.admit.as_ref()),
        };
        crate::replicated::consistent_registration(cfg, &columns, &hooks)
    }

    fn replication(&self) -> syn::Result<TokenStream2> {
        let input = self.input;
        if let Some(cfg) = &input.consistent {
            return self.consistent_replication(cfg);
        }
        let (false, Some(lww)) = (input.shared, &input.lww) else {
            return Ok(quote! {});
        };
        let crate_path = self.crate_path;
        let table = &input.table;
        let mut cols: Vec<String> = vec!["name".to_owned()];
        cols.extend(input.fields.iter().map(|f| f.name.to_string()));
        cols.push("routes".to_owned());
        cols.push("enabled".to_owned());
        cols.push("created_at".to_owned());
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
        Ok(quote! {
            fn #export_fn(
                conn: &#crate_path::rusqlite::Connection,
            ) -> #crate_path::anyhow::Result<#crate_path::json::ReplicaJson> {
                #crate_path::replicate_table::export_table(conn, #table, &[#(#col_literals),*], "name")
            }
            fn #merge_fn(
                conn: &#crate_path::rusqlite::Connection,
                rows: #crate_path::json::ReplicaJson,
            ) -> #crate_path::anyhow::Result<usize> {
                #crate_path::replicate_table::merge_table(
                    conn,
                    #crate_path::replicate_table::TableShape {
                        table: #table,
                        columns: &[#(#col_literals),*],
                        pk: "name",
                        lww: #lww_lit,
                        peer_writable: &[#(#writable_literals),*],
                    },
                    rows,
                )
            }
            #crate_path::inventory::submit! {
                #crate_path::ReplicatedRegistration {
                    name: #table,
                    export: #export_fn,
                    merge: #merge_fn,
                    keys: &[#(#keys),*],
                    peer_delete: ::std::option::Option::None,
                    unhashed: &[],
                }
            }
        })
    }

    fn schema_fragment(&self) -> syn::Result<TokenStream2> {
        let crate_path = self.crate_path;
        let plugin_lit = &self.plugin_lit;
        if self.input.shared {
            return Ok(quote! {
                #crate_path::inventory::submit! {
                    #crate_path::SharedEndpointProvider { plugin: #plugin_lit }
                }
            });
        }
        let table = &self.input.table;
        let create_table_sql = self.create_table_sql()?;
        Ok(quote! {
            #crate_path::inventory::submit! {
                #crate_path::SchemaFragment { name: #table, sql: #create_table_sql }
            }
        })
    }

    fn require_fn(&self) -> TokenStream2 {
        let crate_path = self.crate_path;
        let row_ident = &self.row_ident;
        let plugin_lit = &self.plugin_lit;
        quote! {
            pub fn require(name: &str) -> Result<#row_ident> {
                use #crate_path::anyhow::{anyhow, bail};
                let row = get(name)?
                    .ok_or_else(|| anyhow!(concat!(#plugin_lit, " endpoint '{}' not registered"), name))?;
                if !row.enabled {
                    bail!(concat!(#plugin_lit, " endpoint '{}' is disabled"), name);
                }
                Ok(row)
            }
        }
    }

    fn shared_from_row_field(&self, f: &EndpointField) -> TokenStream2 {
        let crate_path = self.crate_path;
        let n = &f.name;
        if n == "token_id" {
            return quote! { #n: field_from_row(m, "auth_principal")?, };
        }
        if n == "insecure" {
            return quote! { #n: field_from_row(m, "insecure")?, };
        }
        if f.secret {
            return quote! { #n: ::std::default::Default::default(), };
        }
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

    fn shared_dbrow_codec(&self) -> TokenStream2 {
        let crate_path = self.crate_path;
        let row_ident = &self.row_ident;
        let fields = &self.input.fields;
        let field_named = |name: &str| fields.iter().any(|f| f.name == name);
        let auth_principal_write = if field_named("token_id") {
            quote! { ToDbValue::to_dbvalue(&ep.token_id) }
        } else {
            quote! { DbValue::Null }
        };
        let insecure_write = if field_named("insecure") {
            quote! { ToDbValue::to_dbvalue(&ep.insecure) }
        } else {
            quote! { DbValue::Null }
        };
        let from_row_fields: Vec<TokenStream2> = fields
            .iter()
            .map(|f| self.shared_from_row_field(f))
            .collect();
        let config_fields: Vec<&EndpointField> = fields
            .iter()
            .filter(|f| !f.secret && f.name != "token_id" && f.name != "insecure")
            .collect();
        let config_idents: Vec<&Ident> = config_fields.iter().map(|f| &f.name).collect();
        let config_names: Vec<String> = config_fields.iter().map(|f| f.name.to_string()).collect();
        quote! {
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
                    DbValue::Text(#crate_path::json::ConfigJson::Object(__cfg).to_string()),
                );
                m.insert(
                    ::std::string::String::from("updated_at"),
                    DbValue::Int(#crate_path::now_millis_since_epoch()),
                );
                m
            }

            fn from_dbrow(m: &DbRow) -> Result<#row_ident> {
                let __cfg: #crate_path::json::ConfigJson = match field_from_row::<::std::option::Option<::std::string::String>>(m, "config")? {
                    ::std::option::Option::Some(raw) => #crate_path::serde_json::from_str(&raw)
                        .map_err(|e| #crate_path::anyhow::anyhow!("{PROVIDER} row has malformed config: {e}"))?,
                    ::std::option::Option::None => #crate_path::json::ConfigJson::Null,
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
        }
    }

    fn shared_row_lookup(&self) -> TokenStream2 {
        let crate_path = self.crate_path;
        quote! {
            fn is_ours(r: &DbRow) -> bool {
                field_from_row::<::std::string::String>(r, "provider")
                    .map(|p| p == PROVIDER)
                    .unwrap_or(false)
            }

            fn resolve_id(name: &str) -> Result<::std::option::Option<::std::string::String>> {
                let rows = list_rows()?;
                for r in &rows {
                    if is_ours(r)
                        && field_from_row::<::std::string::String>(r, "name")? == name
                    {
                        return Ok(::std::option::Option::Some(field_from_row(r, "id")?));
                    }
                }
                Ok(::std::option::Option::None)
            }

            pub fn find_key(
                key: &str,
            ) -> Result<::std::option::Option<(::std::string::String, ::std::string::String)>> {
                let rows = list_rows()?;
                for r in rows.iter().filter(|r| is_ours(r)) {
                    let id: ::std::string::String = field_from_row(r, "id")?;
                    let name: ::std::string::String = field_from_row(r, "name")?;
                    if id == key || name == key {
                        return Ok(::std::option::Option::Some((id, name)));
                    }
                }
                Ok(::std::option::Option::None)
            }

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
        }
    }

    fn shared_reads(&self) -> TokenStream2 {
        let row_ident = &self.row_ident;
        let require_fn = self.require_fn();
        quote! {
            pub fn list() -> Result<::std::vec::Vec<#row_ident>> {
                let rows = list_rows()?;
                Ok(rows
                    .iter()
                    .filter(|r| is_ours(r))
                    .filter_map(|r| skip_undecodable(r, from_dbrow(r)))
                    .collect())
            }

            pub fn get(name: &str) -> Result<::std::option::Option<#row_ident>> {
                let rows = list_rows()?;
                for r in &rows {
                    if is_ours(r)
                        && field_from_row::<::std::string::String>(r, "name")? == name
                    {
                        return Ok(::std::option::Option::Some(from_dbrow(r)?));
                    }
                }
                Ok(::std::option::Option::None)
            }

            pub fn list_with_ids() -> Result<::std::vec::Vec<(::std::string::String, #row_ident)>> {
                let rows = list_rows()?;
                Ok(rows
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
        }
    }

    fn shared_writes(&self) -> TokenStream2 {
        let crate_path = self.crate_path;
        let row_ident = &self.row_ident;
        let remove_secrets_call = if self.has_shared_secrets() {
            quote! { if reply.affected > 0 { remove_secrets(name)?; } }
        } else {
            quote! {}
        };
        quote! {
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
        }
    }

    fn shared_secret_store_stmt(&self, f: &EndpointField) -> TokenStream2 {
        let crate_path = self.crate_path;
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
    }

    fn shared_secret_fns(&self) -> TokenStream2 {
        if !self.has_shared_secrets() {
            return quote! {};
        }
        let crate_path = self.crate_path;
        let row_ident = &self.row_ident;
        let shared_secrets = self.shared_secrets();
        let store_stmts: Vec<TokenStream2> = shared_secrets
            .iter()
            .map(|f| self.shared_secret_store_stmt(f))
            .collect();
        let secret_names: Vec<String> = shared_secrets.iter().map(|f| f.name.to_string()).collect();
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
    }

    fn shared_endpoint_db(&self) -> TokenStream2 {
        let crate_path = self.crate_path;
        let row_ident = &self.row_ident;
        let plugin_lit = &self.plugin_lit;
        let codec = self.shared_dbrow_codec();
        let lookup = self.shared_row_lookup();
        let reads = self.shared_reads();
        let writes = self.shared_writes();
        let secret_fns = self.shared_secret_fns();
        quote! {
            pub mod endpoint_db {
                use super::#row_ident;
                use #crate_path::anyhow::Result;
                use #crate_path::abi::{DbOp, DbRow, DbValue};
                use #crate_path::runtime::{db_op, field_from_row, ToDbValue};

                const TABLE: &str = "endpoints";
                const PROVIDER: &str = #plugin_lit;

                fn list_rows() -> Result<::std::vec::Vec<DbRow>> {
                    Ok(db_op(&DbOp::List {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                    })?
                    .rows)
                }

                #codec
                #lookup
                #reads
                #writes
                #secret_fns
            }
        }
    }

    fn table_dbrow_codec(&self) -> TokenStream2 {
        let crate_path = self.crate_path;
        let row_ident = &self.row_ident;
        let field_idents: Vec<&Ident> = self.input.fields.iter().map(|f| &f.name).collect();
        let field_names: Vec<String> = self
            .input
            .fields
            .iter()
            .map(|f| f.name.to_string())
            .collect();
        let lww_stamp = self.lww_stamp();
        quote! {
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
        }
    }

    fn table_crud(&self) -> TokenStream2 {
        let row_ident = &self.row_ident;
        let require_fn = self.require_fn();
        quote! {
            pub fn list() -> Result<::std::vec::Vec<#row_ident>> {
                let rows = list_rows()?;
                rows.iter().map(from_dbrow).collect()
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

    fn table_endpoint_db(&self) -> TokenStream2 {
        let crate_path = self.crate_path;
        let row_ident = &self.row_ident;
        let table = &self.input.table;
        let codec = self.table_dbrow_codec();
        let crud = self.table_crud();
        quote! {
            pub mod endpoint_db {
                use super::#row_ident;
                use #crate_path::anyhow::Result;
                use #crate_path::abi::{DbOp, DbRow, DbValue};
                use #crate_path::runtime::{db_op, field_from_row, ToDbValue};

                const TABLE: &str = #table;

                fn list_rows() -> Result<::std::vec::Vec<DbRow>> {
                    Ok(db_op(&DbOp::List {
                        namespace: ::std::string::String::new(),
                        table: ::std::string::String::from(TABLE),
                    })?
                    .rows)
                }

                #codec
                #crud
            }
        }
    }

    fn endpoint_db_mod(&self) -> TokenStream2 {
        if self.input.shared {
            self.shared_endpoint_db()
        } else {
            self.table_endpoint_db()
        }
    }

    fn secret_hooks(&self) -> SecretHooks {
        if !self.has_shared_secrets() {
            return SecretHooks {
                create_validate: quote! {},
                create_store: quote! {},
                update_store: quote! {},
            };
        }
        let crate_path = self.crate_path;
        SecretHooks {
            create_validate: quote! { #crate_path::runtime::validate_endpoint_name(&args.name)?; },
            create_store: quote! {
                if let ::std::result::Result::Err(e) = endpoint_db::store_secrets(&row) {
                    let _ = endpoint_db::remove(&row.name);
                    return ::std::result::Result::Err(e);
                }
            },
            update_store: quote! { endpoint_db::store_secrets(&row)?; },
        }
    }

    fn name_args_struct(&self, args: &Ident) -> TokenStream2 {
        let crate_path = self.crate_path;
        let serde_attrs = self.serde_attrs();
        quote! {
            #[derive(#crate_path::clap::Args, #crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema)]
            #serde_attrs
            #[serde(rename_all = "camelCase")]
            pub struct #args { #[arg(long)] pub name: ::std::string::String }
        }
    }

    fn output_attrs(&self) -> TokenStream2 {
        let crate_path = self.crate_path;
        let serde_attrs = self.serde_attrs();
        quote! {
            #[derive(#crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema)]
            #serde_attrs
            #[serde(rename_all = "camelCase")]
        }
    }

    fn serde_attrs(&self) -> TokenStream2 {
        let serde_path_str = &self.serde_path_str;
        let schemars_path_str = &self.schemars_path_str;
        quote! {
            #[serde(crate = #serde_path_str)]
            #[schemars(crate = #schemars_path_str)]
        }
    }

    fn skips(&self, verb: &str) -> bool {
        self.input.skip.contains(verb)
    }

    fn list_tool(&self) -> TokenStream2 {
        let macros = crate::macros_path();
        if self.skips("list") {
            return quote! {};
        }
        let crate_path = self.crate_path;
        let entry_ident = &self.entry_ident;
        let plugin_lit = &self.plugin_lit;
        let serde_attrs = self.serde_attrs();
        let entry_from_row = self.entry_from_row();
        let CrudTool {
            args,
            output,
            fn_ident,
            id,
            doc,
        } = self.crud_tool(
            "list",
            &format!("List registered {} endpoints.", self.plugin_str),
        );
        quote! {
            #[derive(#crate_path::clap::Args, #crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema, Default)]
            #serde_attrs
            #[serde(rename_all = "camelCase", default)]
            pub struct #args {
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
            #serde_attrs
            #[serde(rename_all = "camelCase", default)]
            pub struct #output {
                pub endpoints: ::std::vec::Vec<#entry_ident>,
                #[serde(skip_serializing_if = "::std::option::Option::is_none")]
                #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
                pub next_cursor: ::std::option::Option<::std::string::String>,
                #[serde(skip_serializing_if = "::std::option::Option::is_none")]
                #[schemars(description = "Total endpoints across all pages.")]
                pub total: ::std::option::Option<u64>,
            }

            #[#macros::tool(domain = #plugin_lit, verb = "list", id = #id, description = #doc)]
            async fn #fn_ident(args: #args, _ctx: &#crate_path::contract::ToolCtx) -> #crate_path::anyhow::Result<#output> {
                let mut endpoints: ::std::vec::Vec<#entry_ident> = endpoint_db::list()?
                    .into_iter()
                    .map(|row| -> #crate_path::anyhow::Result<#entry_ident> { Ok(#entry_ident {
                        name: row.name.clone(),
                        #( #entry_from_row )*
                        enabled: row.enabled,
                    }) })
                    .collect::<#crate_path::anyhow::Result<_>>()?;
                endpoints.sort_by(|a, b| a.name.cmp(&b.name));
                let params = #crate_path::contract::paging::PageParams { limit: args.limit, cursor: args.cursor };
                let page = #crate_path::contract::paging::Page::from_slice(endpoints, &params);
                Ok(#output {
                    endpoints: page.items,
                    next_cursor: page.next_cursor,
                    total: page.total,
                })
            }
        }
    }

    fn detail_tool(&self) -> TokenStream2 {
        let macros = crate::macros_path();
        if self.skips("detail") {
            return quote! {};
        }
        let crate_path = self.crate_path;
        let entry_ident = &self.entry_ident;
        let plugin_lit = &self.plugin_lit;
        let entry_from_row = self.entry_from_row();
        let CrudTool {
            args,
            output,
            fn_ident,
            id,
            doc,
        } = self.crud_tool(
            "detail",
            &format!("Detail for a single {} endpoint.", self.plugin_str),
        );
        let name_args = self.name_args_struct(&args);
        let output_attrs = self.output_attrs();
        quote! {
            #name_args

            #output_attrs
            pub struct #output { pub endpoint: #entry_ident }

            #[#macros::tool(domain = #plugin_lit, verb = "detail", id = #id, description = #doc)]
            async fn #fn_ident(args: #args, _ctx: &#crate_path::contract::ToolCtx) -> #crate_path::anyhow::Result<#output> {
                let row = endpoint_db::get(&args.name)?
                    .ok_or_else(|| #crate_path::runtime::missing_row_error(#plugin_lit, &args.name))?;
                Ok(#output { endpoint: #entry_ident {
                    name: row.name.clone(),
                    #( #entry_from_row )*
                    enabled: row.enabled,
                }})
            }
        }
    }

    fn create_tool(&self, hooks: &SecretHooks) -> TokenStream2 {
        let macros = crate::macros_path();
        if self.skips("create") {
            return quote! {};
        }
        let crate_path = self.crate_path;
        let entry_ident = &self.entry_ident;
        let row_ident = &self.row_ident;
        let plugin_lit = &self.plugin_lit;
        let serde_attrs = self.serde_attrs();
        let entry_from_row = self.entry_from_row();
        let create_field_decls = self.create_field_decls();
        let create_row_fields = self.create_row_fields();
        let SecretHooks {
            create_validate,
            create_store,
            ..
        } = hooks;
        let CrudTool {
            args,
            output,
            fn_ident,
            id,
            doc,
        } = self.crud_tool(
            "create",
            &format!(
                "Register a new {} endpoint. Errors if `name` is already taken.",
                self.plugin_str
            ),
        );
        let output_attrs = self.output_attrs();
        quote! {
            #[derive(#crate_path::clap::Args, #crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema)]
            #serde_attrs
            #[serde(rename_all = "camelCase")]
            pub struct #args {
                #[arg(long)] pub name: ::std::string::String,
                #( #create_field_decls )*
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

            #output_attrs
            pub struct #output { pub endpoint: #entry_ident }

            #[#macros::tool(domain = #plugin_lit, verb = "create", id = #id, description = #doc)]
            async fn #fn_ident(args: #args, _ctx: &#crate_path::contract::ToolCtx) -> #crate_path::anyhow::Result<#output> {
                #create_validate
                let row = #row_ident {
                    name: args.name.clone(),
                    #( #create_row_fields )*
                    routes: #crate_path::route::Routes::from(args.routes),
                    enabled: true,
                };
                endpoint_db::insert(&row)
                    .map_err(|e| #crate_path::runtime::map_insert_conflict(e, #plugin_lit, &row.name))?;
                #create_store
                Ok(#output { endpoint: #entry_ident {
                    name: row.name.clone(),
                    #( #entry_from_row )*
                    enabled: row.enabled,
                }})
            }
        }
    }

    fn update_args_struct(&self, args: &Ident) -> TokenStream2 {
        let crate_path = self.crate_path;
        let serde_attrs = self.serde_attrs();
        let update_field_decls = self.update_field_decls();
        quote! {
            #[derive(#crate_path::clap::Args, #crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema, Default)]
            #serde_attrs
            #[serde(rename_all = "camelCase", default)]
            pub struct #args {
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
        }
    }

    fn update_tool(&self, hooks: &SecretHooks) -> TokenStream2 {
        let macros = crate::macros_path();
        if self.skips("update") {
            return quote! {};
        }
        let crate_path = self.crate_path;
        let entry_ident = &self.entry_ident;
        let plugin_lit = &self.plugin_lit;
        let entry_from_row = self.entry_from_row();
        let update_patch_stanzas = self.update_patch_stanzas();
        let SecretHooks {
            create_validate,
            update_store,
            ..
        } = hooks;
        let CrudTool {
            args,
            output,
            fn_ident,
            id,
            doc,
        } = self.crud_tool(
            "update",
            &format!(
                "Modify an existing {} endpoint. PATCH semantics — must already exist.",
                self.plugin_str
            ),
        );
        let args_struct = self.update_args_struct(&args);
        let output_attrs = self.output_attrs();
        quote! {
            #args_struct

            #output_attrs
            pub struct #output {
                pub endpoint: #entry_ident,
                pub applied: ::std::vec::Vec<::std::string::String>,
            }

            #[#macros::tool(domain = #plugin_lit, verb = "update", id = #id, description = #doc)]
            async fn #fn_ident(args: #args, _ctx: &#crate_path::contract::ToolCtx) -> #crate_path::anyhow::Result<#output> {
                #create_validate
                let mut row = endpoint_db::get(&args.name)?
                    .ok_or_else(|| #crate_path::runtime::missing_row_error(#plugin_lit, &args.name))?;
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
                Ok(#output {
                    endpoint: #entry_ident {
                        name: row.name.clone(),
                        #( #entry_from_row )*
                        enabled: row.enabled,
                    },
                    applied,
                })
            }
        }
    }

    fn delete_tool(&self) -> TokenStream2 {
        let macros = crate::macros_path();
        if self.skips("delete") {
            return quote! {};
        }
        let crate_path = self.crate_path;
        let plugin_lit = &self.plugin_lit;
        let CrudTool {
            args,
            output,
            fn_ident,
            id,
            doc,
        } = self.crud_tool(
            "delete",
            &format!(
                "Remove a registered {} endpoint. Idempotent.",
                self.plugin_str
            ),
        );
        let name_args = self.name_args_struct(&args);
        let output_attrs = self.output_attrs();
        quote! {
            #name_args

            #output_attrs
            pub struct #output { pub name: ::std::string::String, pub changed: bool }

            #[#macros::tool(domain = #plugin_lit, verb = "delete", id = #id, description = #doc)]
            async fn #fn_ident(args: #args, _ctx: &#crate_path::contract::ToolCtx) -> #crate_path::anyhow::Result<#output> {
                let changed = endpoint_db::remove(&args.name)?;
                Ok(#output { name: args.name, changed })
            }
        }
    }
}

fn is_uuid_id(f: &EndpointField) -> bool {
    f.name == "id"
}

fn update_patch_stanza(f: &EndpointField) -> TokenStream2 {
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
}

pub(crate) fn expand(input: &EndpointResource) -> syn::Result<TokenStream2> {
    let generator = Generator::new(input);
    generator.reject_unmarked_shared_secrets()?;
    let crate_path = generator.crate_path;
    let row_ident = &generator.row_ident;
    let entry_ident = &generator.entry_ident;
    let entry_schema_name = format!("{}Entry", pascal(&generator.plugin_str));
    let serde_attrs = generator.serde_attrs();
    let row_field_decls = generator.row_field_decls();
    let entry_field_decls = generator.entry_field_decls();
    let schema_fragment = generator.schema_fragment()?;
    let replication = generator.replication()?;
    let endpoint_db_mod = generator.endpoint_db_mod();
    let hooks = generator.secret_hooks();
    let list_tool = generator.list_tool();
    let detail_tool = generator.detail_tool();
    let create_tool = generator.create_tool(&hooks);
    let update_tool = generator.update_tool(&hooks);
    let delete_tool = generator.delete_tool();

    Ok(quote! {
        #[derive(Debug, Clone)]
        pub struct #row_ident {
            pub name: ::std::string::String,
            #( #row_field_decls )*
            pub routes: #crate_path::route::Routes,
            pub enabled: bool,
        }

        #schema_fragment

        #replication

        #endpoint_db_mod

        #[derive(#crate_path::serde::Serialize, #crate_path::serde::Deserialize, #crate_path::schemars::JsonSchema, Debug, Clone)]
        #serde_attrs
        #[schemars(rename = #entry_schema_name)]
        #[serde(rename_all = "camelCase")]
        pub struct #entry_ident {
            pub name: ::std::string::String,
            #( #entry_field_decls )*
            pub routes: #crate_path::route::Routes,
            pub enabled: bool,
        }

        #list_tool
        #detail_tool
        #create_tool
        #update_tool
        #delete_tool
    })
}
