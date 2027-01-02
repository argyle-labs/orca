use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::{
    Data, DeriveInput, Expr, ExprLit, Field, Fields, Ident, Lit, MetaNameValue, Token,
    punctuated::Punctuated,
};

#[must_use]
pub fn expand_replicated_list(input: &DeriveInput, list: &syn::MetaList) -> TokenStream2 {
    match parse_tier(list).and_then(|consistent| expand_consistent(input, &consistent)) {
        Ok(ts) => ts,
        Err(e) => e.to_compile_error(),
    }
}

fn field_list(val: &str) -> Vec<String> {
    val.split(',')
        .map(|f| f.trim().to_owned())
        .filter(|f| !f.is_empty())
        .collect()
}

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

fn replicate_bool(value: &Expr) -> syn::Result<bool> {
    if let Expr::Lit(ExprLit {
        lit: Lit::Bool(b), ..
    }) = value
    {
        Ok(b.value)
    } else {
        Err(syn::Error::new_spanned(value, "expected a bool literal"))
    }
}

pub(crate) struct ConsistentAttr {
    pub(crate) table: String,
    pub(crate) key: Vec<String>,
    pub(crate) mutable: Vec<String>,
    pub(crate) unique: Vec<Vec<String>>,
    pub(crate) local_table: Option<String>,
    pub(crate) local: Vec<String>,
    pub(crate) on_apply: Option<syn::Path>,
    pub(crate) verify: Option<syn::Path>,
    pub(crate) admit: Option<syn::Path>,
    pub(crate) delete: DeleteAttr,
    pub(crate) expires: Option<String>,
    pub(crate) node_only_read: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeleteAttr {
    Verified,
    AppendOnly,
    SealedTombstone,
}

impl DeleteAttr {
    pub(crate) fn parse(value: &Expr) -> syn::Result<Self> {
        match replicate_string(value)?.as_str() {
            "verified" => Ok(Self::Verified),
            "append_only" => Ok(Self::AppendOnly),
            "sealed_tombstone" => Ok(Self::SealedTombstone),
            other => Err(syn::Error::new_spanned(
                value,
                format!("unknown replicate(...) delete policy '{other}'"),
            )),
        }
    }

    fn variant(self) -> TokenStream2 {
        match self {
            Self::Verified => quote! { Verified },
            Self::AppendOnly => quote! { AppendOnly },
            Self::SealedTombstone => quote! { SealedTombstone },
        }
    }
}

fn parse_tier(list: &syn::MetaList) -> syn::Result<ConsistentAttr> {
    let items = list.parse_args_with(Punctuated::<MetaNameValue, Token![,]>::parse_terminated)?;
    let tier = items
        .iter()
        .find(|nv| nv.path.is_ident("tier"))
        .map(|nv| replicate_string(&nv.value))
        .transpose()?;
    match tier.as_deref() {
        None | Some("consistent") => parse_consistent(&items),
        Some(other) => Err(syn::Error::new_spanned(
            list,
            format!("unknown replicate(...) tier '{other}'"),
        )),
    }
}

fn parse_consistent(items: &Punctuated<MetaNameValue, Token![,]>) -> syn::Result<ConsistentAttr> {
    let mut table = None;
    let mut pk = None;
    let mut mutable = Vec::new();
    let mut unique = Vec::new();
    let mut local_table = None;
    let mut local = Vec::new();
    let mut on_apply = None;
    let mut verify = None;
    let mut admit = None;
    let mut delete = DeleteAttr::Verified;
    let mut expires = None;
    let mut node_only_read = false;
    for nv in items {
        let key = nv
            .path
            .get_ident()
            .map(ToString::to_string)
            .unwrap_or_default();
        match key.as_str() {
            "tier" | "crate" => {}
            "on_apply" => on_apply = Some(crate::parse_path(&nv.value)?),
            "verify" => verify = Some(crate::parse_path(&nv.value)?),
            "admit" => admit = Some(crate::parse_path(&nv.value)?),
            "delete" => delete = DeleteAttr::parse(&nv.value)?,
            "expires" => expires = Some(replicate_string(&nv.value)?),
            "node_only_read" => node_only_read = replicate_bool(&nv.value)?,
            "table" => table = Some(replicate_string(&nv.value)?),
            "pk" => pk = Some(field_list(&replicate_string(&nv.value)?)),
            "mutable" => mutable = field_list(&replicate_string(&nv.value)?),
            "unique" => unique = unique_list(&replicate_string(&nv.value)?),
            "local_table" => local_table = Some(replicate_string(&nv.value)?),
            "local" => local = field_list(&replicate_string(&nv.value)?),
            other => {
                return Err(syn::Error::new_spanned(
                    &nv.path,
                    format!("replicate(...) key '{other}' does not apply to tier = \"consistent\""),
                ));
            }
        }
    }
    Ok(ConsistentAttr {
        table: table
            .ok_or_else(|| syn::Error::new(Span::call_site(), "replicate(...) requires `table`"))?,
        key: pk.unwrap_or_else(|| vec!["id".to_owned()]),
        mutable,
        unique,
        local_table,
        local,
        on_apply,
        verify,
        admit,
        delete,
        expires,
        node_only_read,
    })
}

fn unique_list(val: &str) -> Vec<Vec<String>> {
    val.split(';')
        .map(field_list)
        .filter(|columns| !columns.is_empty())
        .collect()
}

pub(crate) fn optional(value: Option<impl quote::ToTokens>) -> TokenStream2 {
    value.map_or_else(
        || quote! { ::std::option::Option::None },
        |value| quote! { ::std::option::Option::Some(#value) },
    )
}

fn consistent_verify(ty: &Ident, cfg: &ConsistentAttr) -> TokenStream2 {
    cfg.verify.as_ref().map_or_else(
        TokenStream2::new,
        |check| {
            let checked = if cfg.delete == DeleteAttr::Verified {
                quote! {
                    match row {
                        ::std::option::Option::Some(row) => ::db::consistent::row_of::<#ty>(conn, row)
                            .is_ok_and(|row| #check(conn, before.as_ref(), ::std::option::Option::Some(&row))),
                        ::std::option::Option::None => #check(conn, before.as_ref(), ::std::option::Option::None),
                    }
                }
            } else {
                quote! {
                    row.is_some_and(|row| {
                        ::db::consistent::row_of::<#ty>(conn, row)
                            .is_ok_and(|row| #check(conn, before.as_ref(), &row))
                    })
                }
            };
            quote! {
                    fn __consistent_verify(
                        conn: &::db::rusqlite::Connection,
                        before: ::std::option::Option<&[::db::rusqlite::types::Value]>,
                        row: ::std::option::Option<&[::db::rusqlite::types::Value]>,
                    ) -> bool {
                        let before = match before {
                            ::std::option::Option::Some(before) => {
                                match ::db::consistent::row_of::<#ty>(conn, before) {
                                    ::std::result::Result::Ok(before) => ::std::option::Option::Some(before),
                                    ::std::result::Result::Err(_) => return false,
                                }
                            }
                            ::std::option::Option::None => ::std::option::Option::None,
                        };
                        #checked
                    }
            }
        },
    )
}

fn consistent_admit(ty: &Ident, cfg: &ConsistentAttr) -> TokenStream2 {
    cfg.admit.as_ref().map_or_else(TokenStream2::new, |check| {
        quote! {
                fn __consistent_admit(
                    conn: &::db::rusqlite::Connection,
                    row: &[::db::rusqlite::types::Value],
                ) -> ::core::result::Result<(), ::std::string::String> {
                    let row = ::db::consistent::row_of::<#ty>(conn, row)
                        .map_err(|e| format!("the row does not decode: {e}"))?;
                    #check(conn, &row)
                }
        }
    })
}

fn expand_consistent(input: &DeriveInput, cfg: &ConsistentAttr) -> syn::Result<TokenStream2> {
    let ty = &input.ident;
    let field_names: Vec<String> = named_fields(input)?
        .iter()
        .filter_map(|f| f.ident.as_ref().map(ToString::to_string))
        .collect();
    let checked = cfg
        .key
        .iter()
        .map(|f| ("pk", f))
        .chain(cfg.mutable.iter().map(|f| ("mutable", f)))
        .chain(cfg.unique.iter().flatten().map(|f| ("unique", f)))
        .chain(cfg.local.iter().map(|f| ("local", f)))
        .chain(cfg.expires.iter().map(|f| ("expires", f)));
    for (role, f) in checked {
        require_field(&field_names, ty, role, f)?;
    }
    let verify_fn = consistent_verify(ty, cfg);
    let admit_fn = consistent_admit(ty, cfg);
    let hooks = Hooks {
        verify: optional(cfg.verify.as_ref().map(|_| quote! { __consistent_verify })),
        admit: optional(cfg.admit.as_ref().map(|_| quote! { __consistent_admit })),
    };
    let registration = consistent_registration(cfg, &field_names, &hooks)?;
    Ok(quote! {
        const _: () = {
            #verify_fn
            #admit_fn

            #registration
        };
    })
}

pub(crate) struct Hooks {
    pub(crate) verify: TokenStream2,
    pub(crate) admit: TokenStream2,
}

pub(crate) fn consistent_registration(
    cfg: &ConsistentAttr,
    field_names: &[String],
    hooks: &Hooks,
) -> syn::Result<TokenStream2> {
    let local = match (&cfg.local_table, cfg.local.is_empty()) {
        (None, true) => quote! { ::std::option::Option::None },
        (Some(local_table), false) => {
            let local = &cfg.local;
            quote! {
                ::std::option::Option::Some(::db::consistent::LocalColumns {
                    table: #local_table,
                    columns: &[ #( #local ),* ],
                })
            }
        }
        (None, false) | (Some(_), true) => {
            return Err(syn::Error::new(
                Span::call_site(),
                "`local` columns and `local_table` go together",
            ));
        }
    };
    let columns = field_names.iter().filter(|f| !cfg.local.contains(f));
    let table = &cfg.table;
    let key = &cfg.key;
    let mutable = &cfg.mutable;
    let unique = cfg
        .unique
        .iter()
        .map(|columns| quote! { &[ #( #columns ),* ] });
    let delete = cfg.delete.variant();
    let expires = optional(cfg.expires.as_ref());
    let node_only_read = cfg.node_only_read;
    let on_apply = optional(cfg.on_apply.as_ref());
    let Hooks { verify, admit } = hooks;
    Ok(quote! {
        ::db::inventory::submit! {
            ::db::consistent::ConsistentTable {
                table: #table,
                key: &[ #( #key ),* ],
                columns: &[ #( #columns ),* ],
                mutable: &[ #( #mutable ),* ],
                unique: &[ #( #unique ),* ],
                local: #local,
                on_apply: #on_apply,
                verify: #verify,
                admit: #admit,
                delete: ::db::consistent::DeletePolicy::#delete,
                expires: #expires,
                node_only_read: #node_only_read,
            }
        }
    })
}

fn named_fields(input: &DeriveInput) -> syn::Result<&Punctuated<Field, Token![,]>> {
    let ty = &input.ident;
    match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(n) => Ok(&n.named),
            Fields::Unnamed(_) | Fields::Unit => Err(syn::Error::new_spanned(
                ty,
                "replicate(...) requires a struct with named fields",
            )),
        },
        Data::Enum(_) | Data::Union(_) => Err(syn::Error::new_spanned(
            ty,
            "replicate(...) can only be applied to structs",
        )),
    }
}

fn require_field(field_names: &[String], ty: &Ident, role: &str, name: &str) -> syn::Result<()> {
    if field_names.iter().any(|f| f == name) {
        Ok(())
    } else {
        Err(syn::Error::new_spanned(
            ty,
            format!("replicate(...) {role} '{name}' is not a field of the struct"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded(list: &TokenStream2, fields: &TokenStream2) -> String {
        let input: DeriveInput = syn::parse2(quote! { pub struct Mount { #fields } }).unwrap();
        let list: syn::MetaList = syn::parse2(quote! { replicate(#list) }).unwrap();
        expand_replicated_list(&input, &list).to_string()
    }

    #[test]
    fn replicate_without_lww_registers_a_consistent_table() {
        let out = expanded(
            &quote! {
                table = "mounts",
                pk = "host,name",
                mutable = "path",
                unique = "host,path",
                local_table = "mount_state",
                local = "mounted",
                delete = "append_only"
            },
            &quote! { host: String, name: String, path: String, mounted: bool },
        );
        assert!(!out.contains("compile_error"), "{out}");
        for want in [
            "ConsistentTable",
            "key : & [\"host\" , \"name\"]",
            "columns : & [\"host\" , \"name\" , \"path\"]",
            "unique : & [& [\"host\" , \"path\"]]",
            "LocalColumns { table : \"mount_state\" , columns : & [\"mounted\"]",
            "DeletePolicy :: AppendOnly",
        ] {
            assert!(out.contains(want), "{want}: {out}");
        }
    }

    #[test]
    fn consistent_refuses_unknown_columns_and_unpaired_local_columns() {
        let fields = quote! { host: String, name: String };
        let unknown = expanded(
            &quote! { table = "mounts", pk = "host,name", unique = "path" },
            &fields,
        );
        assert!(unknown.contains("compile_error"), "{unknown}");
        let unpaired = expanded(
            &quote! { table = "mounts", pk = "host,name", local = "name" },
            &fields,
        );
        assert!(unpaired.contains("go together"), "{unpaired}");
    }
}
