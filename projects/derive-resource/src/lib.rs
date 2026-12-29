#[cfg(not(test))]
use proc_macro::TokenStream;
#[cfg(not(test))]
use proc_macro2::{Span, TokenStream as TokenStream2};
#[cfg(not(test))]
use quote::quote;
#[cfg(not(test))]
use syn::{
    Data, DeriveInput, Expr, ExprLit, Field, Fields, Ident, Lit, MetaNameValue, Token, Type,
    parse_macro_input, punctuated::Punctuated,
};

#[cfg(not(test))]
use derive_support::parse_path;

#[cfg(not(test))]
mod endpoint_resource;
#[cfg(not(test))]
mod endpoint_resource_attr;
#[cfg(not(test))]
mod entity;

#[cfg(not(test))]
#[proc_macro_attribute]
pub fn endpoint_resource(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = parse_macro_input!(attr as endpoint_resource_attr::EndpointResourceAttr);
    let item = parse_macro_input!(item as syn::ItemStruct);
    match endpoint_resource_attr::expand(attr, &item) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

#[cfg(not(test))]
#[proc_macro_derive(FromRow, attributes(entity))]
pub fn derive_from_row(item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as DeriveInput);
    entity::expand_from_row(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

#[cfg(not(test))]
#[proc_macro_derive(Entity, attributes(entity, has_many, belongs_to))]
pub fn derive_entity(item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as DeriveInput);
    entity::expand_entity(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

#[cfg(not(test))]
#[proc_macro_derive(Replicated, attributes(replicate))]
pub fn derive_replicated(item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as DeriveInput);
    expand_replicated_to_tokens(&input).into()
}

#[cfg(not(test))]
fn expand_replicated_to_tokens(input: &DeriveInput) -> TokenStream2 {
    match expand_replicated(input) {
        Ok(ts) => ts,
        Err(e) => e.to_compile_error(),
    }
}

#[cfg(not(test))]
struct ReplicateAttr {
    table: String,
    lww: String,
    pk: String,
    unique: Option<String>,
    protected: Vec<String>,
    peer_delete: Option<syn::Path>,
    verify: Option<syn::Path>,
    immutable: bool,
    crate_path: syn::Path,
}

#[cfg(not(test))]
#[derive(Default)]
struct ReplicateAttrBuilder {
    table: Option<String>,
    lww: Option<String>,
    pk: Option<String>,
    unique: Option<String>,
    protected: Vec<String>,
    peer_delete: Option<syn::Path>,
    verify: Option<syn::Path>,
    immutable: bool,
    crate_path: Option<syn::Path>,
}

#[cfg(not(test))]
fn replicate_string(value: &Expr) -> syn::Result<String> {
    if let Expr::Lit(ExprLit {
        lit: Lit::Str(s), ..
    }) = value
    {
        Ok(s.value())
    } else {
        Err(syn::Error::new_spanned(value, "expected a string literal"))
    }
}

#[cfg(not(test))]
impl ReplicateAttrBuilder {
    fn apply(&mut self, nv: &MetaNameValue) -> syn::Result<()> {
        let key = nv
            .path
            .get_ident()
            .map(ToString::to_string)
            .unwrap_or_default();
        match key.as_str() {
            "crate" => self.crate_path = Some(parse_path(&nv.value)?),
            "peer_delete" => self.peer_delete = Some(parse_path(&nv.value)?),
            "verify" => self.verify = Some(parse_path(&nv.value)?),
            _ => self.apply_string(&key, nv)?,
        }
        Ok(())
    }

    fn apply_string(&mut self, key: &str, nv: &MetaNameValue) -> syn::Result<()> {
        let val = replicate_string(&nv.value)?;
        match key {
            "table" => self.table = Some(val),
            "lww" => self.lww = Some(val),
            "pk" => self.pk = Some(val),
            "unique" => self.unique = Some(val),
            "immutable" => self.immutable = val == "true",
            "peer_writable" => {
                self.protected = val
                    .split(',')
                    .map(|f| f.trim().to_owned())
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
        Ok(())
    }

    fn build(self) -> syn::Result<ReplicateAttr> {
        Ok(ReplicateAttr {
            table: self.table.ok_or_else(|| {
                syn::Error::new(Span::call_site(), "#[replicate] requires `table`")
            })?,
            lww: self
                .lww
                .ok_or_else(|| syn::Error::new(Span::call_site(), "#[replicate] requires `lww`"))?,
            pk: self.pk.unwrap_or_else(|| "id".to_owned()),
            unique: self.unique,
            protected: self.protected,
            peer_delete: self.peer_delete,
            verify: self.verify,
            immutable: self.immutable,
            crate_path: self
                .crate_path
                .unwrap_or_else(|| syn::parse_quote!(::plugin_toolkit)),
        })
    }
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
    let mut builder = ReplicateAttrBuilder::default();
    for nv in &items {
        builder.apply(nv)?;
    }
    builder.build()
}

#[cfg(not(test))]
fn named_fields<'a>(
    input: &'a DeriveInput,
    derive: &str,
) -> syn::Result<&'a Punctuated<Field, Token![,]>> {
    let ty = &input.ident;
    match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(n) => Ok(&n.named),
            Fields::Unnamed(_) | Fields::Unit => Err(syn::Error::new_spanned(
                ty,
                format!("#[derive({derive})] requires a struct with named fields"),
            )),
        },
        Data::Enum(_) | Data::Union(_) => Err(syn::Error::new_spanned(
            ty,
            format!("#[derive({derive})] can only be applied to structs"),
        )),
    }
}

#[cfg(not(test))]
fn insert_sql(table: &str, columns: &[String]) -> String {
    let placeholders = (1..=columns.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "INSERT INTO {table} ({}) VALUES ({placeholders})",
        columns.join(", ")
    )
}

#[cfg(not(test))]
fn assignments(columns: &[String], skip: &[&String]) -> String {
    columns
        .iter()
        .filter(|f| !skip.contains(f))
        .map(|f| format!("{f} = excluded.{f}"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(not(test))]
fn require_field(field_names: &[String], ty: &Ident, role: &str, name: &str) -> syn::Result<()> {
    if field_names.iter().any(|f| f == name) {
        Ok(())
    } else {
        Err(syn::Error::new_spanned(
            ty,
            format!("#[replicate] {role} '{name}' is not a field of the struct"),
        ))
    }
}

#[cfg(not(test))]
fn validate_replicate_fields(
    cfg: &ReplicateAttr,
    field_names: &[String],
    ty: &Ident,
) -> syn::Result<()> {
    require_field(field_names, ty, "pk", &cfg.pk)?;
    require_field(field_names, ty, "lww", &cfg.lww)?;
    if let Some(u) = &cfg.unique {
        require_field(field_names, ty, "unique", u)?;
    }
    for p in &cfg.protected {
        require_field(field_names, ty, "peer_writable", p)?;
    }
    Ok(())
}

#[cfg(not(test))]
fn locally_owned_fields(cfg: &ReplicateAttr, field_names: &[String]) -> Vec<String> {
    if cfg.immutable {
        return Vec::new();
    }
    field_names
        .iter()
        .filter(|f| **f != cfg.pk && **f != cfg.lww && !cfg.protected.contains(f))
        .cloned()
        .collect()
}

#[cfg(not(test))]
struct ReplicationAttr<'a> {
    cfg: ReplicateAttr,
    ty: &'a Ident,
    named: &'a Punctuated<Field, Token![,]>,
    field_idents: Vec<&'a Ident>,
    field_names: Vec<String>,
    pk_ident: Ident,
    lww_ident: Ident,
}

#[cfg(not(test))]
impl<'a> ReplicationAttr<'a> {
    fn new(input: &'a DeriveInput) -> syn::Result<Self> {
        let mut cfg = parse_replicate_attr(&input.attrs)?;
        let ty = &input.ident;
        let named = named_fields(input, "Replicated")?;
        let field_idents: Vec<&Ident> = named.iter().filter_map(|f| f.ident.as_ref()).collect();
        let field_names: Vec<String> = field_idents.iter().map(ToString::to_string).collect();
        validate_replicate_fields(&cfg, &field_names, ty)?;
        cfg.protected = locally_owned_fields(&cfg, &field_names);
        let pk_ident = Ident::new(&cfg.pk, Span::call_site());
        let lww_ident = Ident::new(&cfg.lww, Span::call_site());
        Ok(Self {
            cfg,
            ty,
            named,
            field_idents,
            field_names,
            pk_ident,
            lww_ident,
        })
    }

    fn assignments_except(&self, skip: &[&String]) -> String {
        assignments(&self.field_names, skip)
    }

    fn select_sql(&self) -> String {
        let columns_csv = self.field_names.join(", ");
        format!(
            "SELECT {columns_csv} FROM {} ORDER BY {} ASC",
            self.cfg.table, self.cfg.pk
        )
    }

    fn insert_sql(&self) -> String {
        let cfg = &self.cfg;
        let pk = &cfg.pk;
        let update_set = self.assignments_except(&[pk]);
        let conflict_clause = match &cfg.unique {
            None if cfg.immutable => format!("ON CONFLICT({pk}) DO NOTHING"),
            None => format!("ON CONFLICT({pk}) DO UPDATE SET {update_set}"),
            Some(unique) => {
                let update_set_unique = self.assignments_except(&[pk, unique]);
                format!(
                    "ON CONFLICT({pk}) DO UPDATE SET {update_set} \
                     ON CONFLICT({unique}) DO UPDATE SET {update_set_unique}"
                )
            }
        };
        format!(
            "{} {conflict_clause}",
            insert_sql(&cfg.table, &self.field_names)
        )
    }

    fn lww_select_sql(&self) -> String {
        let cfg = &self.cfg;
        cfg.unique.as_ref().map_or_else(
            || {
                format!(
                    "SELECT {} FROM {} WHERE {} = ?1",
                    cfg.lww, cfg.table, cfg.pk
                )
            },
            |unique| {
                format!(
                    "SELECT {} FROM {} WHERE {} = ?1 OR {unique} = ?2 \
                     ORDER BY {} DESC LIMIT 1",
                    cfg.lww, cfg.table, cfg.pk, cfg.lww
                )
            },
        )
    }

    fn lww_lookup_params(&self) -> TokenStream2 {
        let crate_path = &self.cfg.crate_path;
        let pk_ident = &self.pk_ident;
        self.cfg.unique.as_ref().map_or_else(
            || quote! { #crate_path::rusqlite::params![row.#pk_ident] },
            |unique| {
                let unique_ident = Ident::new(unique, Span::call_site());
                quote! { #crate_path::rusqlite::params![row.#pk_ident, row.#unique_ident] }
            },
        )
    }

    fn poison_guard(&self) -> TokenStream2 {
        let cfg = &self.cfg;
        let crate_path = &cfg.crate_path;
        let table = &cfg.table;
        let pk = &cfg.pk;
        let pk_ident = &self.pk_ident;
        let lww_lookup_params = self.lww_lookup_params();
        cfg.unique.as_ref().map_or_else(
            || quote! {},
            |unique| {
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
            },
        )
    }

    fn peer_delete(&self) -> TokenStream2 {
        let cfg = &self.cfg;
        let crate_path = &cfg.crate_path;
        cfg.peer_delete.as_ref().map_or_else(
            || {
                if cfg.immutable || !cfg.protected.is_empty() {
                    quote! { ::std::option::Option::None }
                } else {
                    quote! { ::std::option::Option::Some(#crate_path::allow_peer_delete) }
                }
            },
            |pred| quote! { ::std::option::Option::Some(#pred) },
        )
    }

    fn protected_vars(&self) -> Vec<Ident> {
        self.cfg
            .protected
            .iter()
            .map(|p| Ident::new(&format!("__local_{p}"), Span::call_site()))
            .collect()
    }

    fn param_exprs(&self) -> Vec<TokenStream2> {
        let protected_vars = self.protected_vars();
        self.field_idents
            .iter()
            .zip(&self.field_names)
            .map(|(ident, name)| {
                self.cfg
                    .protected
                    .iter()
                    .zip(&protected_vars)
                    .find(|(p, _)| *p == name)
                    .map_or_else(|| quote! { row.#ident }, |(_, var)| quote! { #var })
            })
            .collect()
    }

    fn protected_tys(&self) -> syn::Result<Vec<&'a Type>> {
        self.cfg
            .protected
            .iter()
            .map(|p| {
                self.named
                    .iter()
                    .find(|f| f.ident.as_ref().is_some_and(|i| i == p))
                    .map(|f| &f.ty)
                    .ok_or_else(|| {
                        syn::Error::new_spanned(
                            self.ty,
                            format!("#[replicate] field '{p}' is not a field of the struct"),
                        )
                    })
            })
            .collect()
    }

    fn protected_guard(&self) -> syn::Result<TokenStream2> {
        let cfg = &self.cfg;
        if cfg.protected.is_empty() {
            return Ok(quote! {});
        }
        let crate_path = &cfg.crate_path;
        let table = &cfg.table;
        let pk = &cfg.pk;
        let pk_ident = &self.pk_ident;
        let lww_lookup_params = self.lww_lookup_params();
        let protected_vars = self.protected_vars();
        let protected_idents: Vec<Ident> = cfg
            .protected
            .iter()
            .map(|p| Ident::new(p, Span::call_site()))
            .collect();
        let protected_tys = self.protected_tys()?;
        let protected_idx: Vec<syn::Index> =
            (0..cfg.protected.len()).map(syn::Index::from).collect();
        let lookup_where = cfg.unique.as_ref().map_or_else(
            || format!("{pk} = ?1"),
            |unique| format!("{pk} = ?1 OR {unique} = ?2"),
        );
        let protected_sql = format!(
            "SELECT {} FROM {table} WHERE {lookup_where} ORDER BY {} DESC LIMIT 1",
            cfg.protected.join(", "),
            cfg.lww
        );
        Ok(quote! {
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
        })
    }

    fn verify_guard(&self) -> TokenStream2 {
        let crate_path = &self.cfg.crate_path;
        let table = &self.cfg.table;
        let pk_ident = &self.pk_ident;
        self.cfg.verify.as_ref().map_or_else(
            || quote! {},
            |verify| {
                quote! {
                    if !#verify(conn, row) {
                        #crate_path::replicate_table::audit_reject(
                            #table,
                            &row.#pk_ident,
                            "row failed verification",
                        );
                        continue;
                    }
                }
            },
        )
    }

    fn export_fn(&self) -> TokenStream2 {
        let crate_path = &self.cfg.crate_path;
        let ty = self.ty;
        let select_sql = self.select_sql();
        let field_idents = &self.field_idents;
        let get_indices: Vec<syn::Index> = (0..field_idents.len()).map(syn::Index::from).collect();
        quote! {
            fn __replicate_export(
                conn: &#crate_path::rusqlite::Connection,
            ) -> #crate_path::anyhow::Result<#crate_path::json::ReplicaJson> {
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
        }
    }

    fn merge_fn(&self) -> syn::Result<TokenStream2> {
        let crate_path = &self.cfg.crate_path;
        let ty = self.ty;
        let table = &self.cfg.table;
        let pk_ident = &self.pk_ident;
        let lww_ident = &self.lww_ident;
        let lww_select_sql = self.lww_select_sql();
        let lww_lookup_params = self.lww_lookup_params();
        let insert_sql = self.insert_sql();
        let param_exprs = self.param_exprs();
        let verify_guard = self.verify_guard();
        let poison_guard = self.poison_guard();
        let protected_guard = self.protected_guard()?;
        Ok(quote! {
            fn __replicate_merge(
                conn: &#crate_path::rusqlite::Connection,
                rows: #crate_path::json::ReplicaJson,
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
                    if let ::std::option::Option::Some(local) = &existing
                        && !#crate_path::replicate_table::lww_str_is_newer(&row.#lww_ident, local)
                    {
                        continue;
                    }
                    #poison_guard
                    #protected_guard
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
        })
    }
}

#[cfg(not(test))]
fn expand_replicated(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let replication = ReplicationAttr::new(input)?;
    let crate_path = &replication.cfg.crate_path;
    let ty = replication.ty;
    let table = &replication.cfg.table;
    let export_fn = replication.export_fn();
    let merge_fn = replication.merge_fn()?;
    let peer_delete = replication.peer_delete();
    let key_literals: Vec<&String> = ::std::iter::once(&replication.cfg.pk)
        .chain(replication.cfg.unique.as_ref())
        .collect();
    Ok(quote! {
        const _: () = {
            impl #ty {
                #export_fn

                #merge_fn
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
    })
}
