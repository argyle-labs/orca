#[cfg(not(test))]
use proc_macro::TokenStream;
#[cfg(not(test))]
use proc_macro2::{Span, TokenStream as TokenStream2};
#[cfg(not(test))]
use quote::quote;
#[cfg(not(test))]
use syn::{
    Data, DeriveInput, Expr, ExprLit, Fields, Ident, Lit, MetaNameValue, Token, Type,
    parse_macro_input, punctuated::Punctuated,
};

#[cfg(not(test))]
use derive_support::parse_path;

#[cfg(not(test))]
mod endpoint_resource;
#[cfg(not(test))]
mod endpoint_resource_attr;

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
            .map(ToString::to_string)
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
    }
    Ok(ReplicateAttr {
        table: table
            .ok_or_else(|| syn::Error::new(Span::call_site(), "#[replicate] requires `table`"))?,
        lww: lww
            .ok_or_else(|| syn::Error::new(Span::call_site(), "#[replicate] requires `lww`"))?,
        pk: pk.unwrap_or_else(|| "id".to_owned()),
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
            Fields::Unnamed(_) | Fields::Unit => {
                return Err(syn::Error::new_spanned(
                    ty,
                    "#[derive(Replicated)] requires a struct with named fields",
                ));
            }
        },
        Data::Enum(_) | Data::Union(_) => {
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
    let field_names: Vec<String> = field_idents.iter().map(ToString::to_string).collect();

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

    let columns_csv = field_names.join(", ");
    let select_sql = format!("SELECT {columns_csv} FROM {table} ORDER BY {pk} ASC");

    let get_indices: Vec<syn::Index> = (0..field_idents.len()).map(syn::Index::from).collect();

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

    let poison_guard = cfg.unique.as_ref().map_or_else(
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
    );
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
        .map(|(ident, name)| {
            if let Some(i) = cfg.protected.iter().position(|p| p == name) {
                let var = &protected_vars[i];
                quote! { #var }
            } else {
                quote! { row.#ident }
            }
        })
        .collect();
    let protected_guard = if cfg.protected.is_empty() {
        quote! {}
    } else {
        let protected_idents: Vec<Ident> = cfg
            .protected
            .iter()
            .map(|p| Ident::new(p, Span::call_site()))
            .collect();
        let protected_tys: Vec<&Type> = cfg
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
        let lookup_where = cfg.unique.as_ref().map_or_else(
            || format!("{pk} = ?1"),
            |unique| format!("{pk} = ?1 OR {unique} = ?2"),
        );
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

    let verify_guard = cfg.verify.as_ref().map_or_else(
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
    );

    let expanded = quote! {
        const _: () = {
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
