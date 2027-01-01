use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::{
    Data, DeriveInput, Expr, ExprLit, Field, Fields, Ident, Lit, MetaNameValue, Token, Type,
    punctuated::Punctuated,
};

use crate::parse_path;

#[must_use]
pub fn expand_replicated_list(input: &DeriveInput, list: &syn::MetaList) -> TokenStream2 {
    let expanded = match parse_tier(list) {
        Ok(Some(consistent)) => expand_consistent(input, &consistent),
        Ok(None) => expand_replicated(input, list),
        Err(e) => Err(e),
    };
    match expanded {
        Ok(ts) => ts,
        Err(e) => e.to_compile_error(),
    }
}

struct ReplicateAttr {
    table: String,
    lww: String,
    pk: String,
    unique: Option<String>,
    protected: Vec<String>,
    peer_delete: Option<syn::Path>,
    verify: Option<syn::Path>,
    on_apply: Option<syn::Path>,
    immutable: bool,
    fixed: Vec<String>,
    owner_sealed: Vec<String>,
    signature: RowSignature,
    max: Vec<String>,
    crate_path: syn::Path,
}

#[derive(Default)]
struct ReplicateAttrBuilder {
    table: Option<String>,
    lww: Option<String>,
    pk: Option<String>,
    unique: Option<String>,
    protected: Vec<String>,
    peer_delete: Option<syn::Path>,
    verify: Option<syn::Path>,
    on_apply: Option<syn::Path>,
    immutable: bool,
    fixed: Vec<String>,
    owner_sealed: Vec<String>,
    signature: RowSignature,
    max: Vec<String>,
    crate_path: Option<syn::Path>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum RowSignature {
    #[default]
    Unsigned,
    Sealed,
    CaSigned,
}

const SEAL_FIELDS: [&str; 3] = ["sealed_by", "sealed_at", "seal"];

const CA_SIGNATURE_FIELDS: [&str; 3] = ["signature", "signer_id", "ca_fp"];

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
            "on_apply" => self.on_apply = Some(parse_path(&nv.value)?),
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
            "signed" | "ca_signed" if val == "true" => {
                let wanted = if key == "signed" {
                    RowSignature::Sealed
                } else {
                    RowSignature::CaSigned
                };
                if self.signature != RowSignature::Unsigned && self.signature != wanted {
                    return Err(syn::Error::new_spanned(
                        &nv.path,
                        "replicate(...) `signed` and `ca_signed` are exclusive",
                    ));
                }
                self.signature = wanted;
            }
            "signed" | "ca_signed" => {}
            "immutable_fields" => self.fixed = field_list(&val),
            "sealed_fields" => self.owner_sealed = field_list(&val),
            "max" => self.max = field_list(&val),
            "peer_writable" => self.protected = field_list(&val),
            other => {
                return Err(syn::Error::new_spanned(
                    &nv.path,
                    format!("unknown replicate(...) key '{other}'"),
                ));
            }
        }
        Ok(())
    }

    fn build(self) -> syn::Result<ReplicateAttr> {
        Ok(ReplicateAttr {
            table: self.table.ok_or_else(|| {
                syn::Error::new(Span::call_site(), "replicate(...) requires `table`")
            })?,
            lww: self.lww.ok_or_else(|| {
                syn::Error::new(Span::call_site(), "replicate(...) requires `lww`")
            })?,
            pk: self.pk.unwrap_or_else(|| "id".to_owned()),
            unique: self.unique,
            protected: self.protected,
            peer_delete: self.peer_delete,
            verify: self.verify,
            on_apply: self.on_apply,
            immutable: self.immutable,
            fixed: self.fixed,
            owner_sealed: self.owner_sealed,
            signature: self.signature,
            max: self.max,
            crate_path: self.crate_path.unwrap_or_else(crate::default_crate_path),
        })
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
    pub(crate) crate_path: syn::Path,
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

fn parse_tier(list: &syn::MetaList) -> syn::Result<Option<ConsistentAttr>> {
    let items = list.parse_args_with(Punctuated::<MetaNameValue, Token![,]>::parse_terminated)?;
    let tier = items
        .iter()
        .find(|nv| nv.path.is_ident("tier"))
        .map(|nv| replicate_string(&nv.value))
        .transpose()?;
    let lww = items.iter().any(|nv| nv.path.is_ident("lww"));
    match tier.as_deref() {
        None if lww => Ok(None),
        None | Some("consistent") => parse_consistent(&items).map(Some),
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
    let mut crate_path = None;
    for nv in items {
        let key = nv
            .path
            .get_ident()
            .map(ToString::to_string)
            .unwrap_or_default();
        match key.as_str() {
            "tier" => {}
            "crate" => crate_path = Some(parse_path(&nv.value)?),
            "on_apply" => on_apply = Some(parse_path(&nv.value)?),
            "verify" => verify = Some(parse_path(&nv.value)?),
            "admit" => admit = Some(parse_path(&nv.value)?),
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
        crate_path: crate_path.unwrap_or_else(crate::default_crate_path),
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
    let crate_path = &cfg.crate_path;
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
                        conn: &#crate_path::rusqlite::Connection,
                        before: ::std::option::Option<&[#crate_path::rusqlite::types::Value]>,
                        row: ::std::option::Option<&[#crate_path::rusqlite::types::Value]>,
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
    let crate_path = &cfg.crate_path;
    cfg.admit.as_ref().map_or_else(TokenStream2::new, |check| {
        quote! {
                fn __consistent_admit(
                    conn: &#crate_path::rusqlite::Connection,
                    row: &[#crate_path::rusqlite::types::Value],
                ) -> bool {
                    ::db::consistent::row_of::<#ty>(conn, row).is_ok_and(|row| #check(conn, &row))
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
    let crate_path = &cfg.crate_path;
    let local = match (&cfg.local_table, cfg.local.is_empty()) {
        (None, true) => quote! { ::std::option::Option::None },
        (Some(local_table), false) => {
            let local = &cfg.local;
            quote! {
                ::std::option::Option::Some(#crate_path::LocalColumns {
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
        #crate_path::inventory::submit! {
            #crate_path::ConsistentTable {
                table: #table,
                key: &[ #( #key ),* ],
                columns: &[ #( #columns ),* ],
                mutable: &[ #( #mutable ),* ],
                unique: &[ #( #unique ),* ],
                local: #local,
                on_apply: #on_apply,
                verify: #verify,
                admit: #admit,
                delete: #crate_path::DeletePolicy::#delete,
                expires: #expires,
                node_only_read: #node_only_read,
            }
        }
    })
}

fn parse_replicate_list(list: &syn::MetaList) -> syn::Result<ReplicateAttr> {
    let items = list.parse_args_with(Punctuated::<MetaNameValue, Token![,]>::parse_terminated)?;
    let mut builder = ReplicateAttrBuilder::default();
    for nv in &items {
        builder.apply(nv)?;
    }
    builder.build()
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
    for f in &cfg.fixed {
        require_field(field_names, ty, "immutable_fields", f)?;
    }
    for f in &cfg.owner_sealed {
        require_field(field_names, ty, "sealed_fields", f)?;
    }
    if !cfg.owner_sealed.is_empty() && !cfg.is_sealed() {
        return Err(syn::Error::new_spanned(
            ty,
            "replicate(...) `sealed_fields` needs `signed`",
        ));
    }
    for f in &cfg.max {
        require_field(field_names, ty, "max", f)?;
    }
    if cfg.is_sealed() {
        if cfg.fixed.is_empty() {
            return Err(syn::Error::new_spanned(
                ty,
                "replicate(...) `signed` seals `immutable_fields`; declare them",
            ));
        }
        for f in SEAL_FIELDS {
            require_field(field_names, ty, "seal field", f)?;
        }
    }
    if cfg.is_ca_signed() {
        for f in CA_SIGNATURE_FIELDS {
            require_field(field_names, ty, "CA signature field", f)?;
        }
    }
    Ok(())
}

fn locally_owned_fields(cfg: &ReplicateAttr, field_names: &[String]) -> Vec<String> {
    if cfg.immutable {
        return Vec::new();
    }
    field_names
        .iter()
        .filter(|f| {
            **f != cfg.pk
                && **f != cfg.lww
                && !cfg.protected.contains(f)
                && !cfg.fixed_columns().any(|c| c == f.as_str())
        })
        .cloned()
        .collect()
}

impl ReplicateAttr {
    fn is_sealed(&self) -> bool {
        self.signature == RowSignature::Sealed
    }

    fn is_ca_signed(&self) -> bool {
        self.signature == RowSignature::CaSigned
    }

    fn fixed_columns(&self) -> impl Iterator<Item = &str> {
        self.fixed
            .iter()
            .map(String::as_str)
            .chain(self.owner_columns())
    }

    fn owner_columns(&self) -> impl Iterator<Item = &str> {
        self.owner_sealed
            .iter()
            .map(String::as_str)
            .chain(SEAL_FIELDS.into_iter().filter(|_| self.is_sealed()))
    }
}

struct ReplicationAttr<'a> {
    cfg: ReplicateAttr,
    ty: &'a Ident,
    named: &'a Punctuated<Field, Token![,]>,
    field_idents: Vec<&'a Ident>,
    field_names: Vec<String>,
    pk_ident: Ident,
    lww_ident: Ident,
}

impl<'a> ReplicationAttr<'a> {
    fn new(input: &'a DeriveInput, list: &syn::MetaList) -> syn::Result<Self> {
        let mut cfg = parse_replicate_list(list)?;
        let ty = &input.ident;
        let named = named_fields(input)?;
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
        self.field_names
            .iter()
            .filter(|f| !skip.contains(f))
            .map(|f| {
                if self.cfg.max.contains(f) {
                    format!("{f} = MAX({f}, excluded.{f})")
                } else {
                    format!("{f} = excluded.{f}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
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
        let columns_csv = self.field_names.join(", ");
        let placeholders = (1..=self.field_idents.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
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
            "INSERT INTO {} ({columns_csv}) VALUES ({placeholders}) {conflict_clause}",
            cfg.table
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
        let owner: Vec<&str> = self.cfg.owner_columns().collect();
        self.field_idents
            .iter()
            .zip(&self.field_names)
            .map(|(ident, name)| {
                if let Some(at) = owner.iter().position(|c| c == name) {
                    let at = syn::Index::from(at);
                    return quote! {
                        match &__owner {
                            ::std::option::Option::Some(local) => ::std::clone::Clone::clone(&local.#at),
                            ::std::option::Option::None => ::std::clone::Clone::clone(&row.#ident),
                        }
                    };
                }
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
        let names: Vec<&str> = self.cfg.protected.iter().map(String::as_str).collect();
        self.tys_of(&names)
    }

    fn tys_of(&self, names: &[&str]) -> syn::Result<Vec<&'a Type>> {
        names
            .iter()
            .map(|p| {
                self.named
                    .iter()
                    .find(|f| f.ident.as_ref().is_some_and(|i| i == *p))
                    .map(|f| &f.ty)
                    .ok_or_else(|| {
                        syn::Error::new_spanned(
                            self.ty,
                            format!("replicate(...) field '{p}' is not a field of the struct"),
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

    fn seal_method(&self) -> TokenStream2 {
        let cfg = &self.cfg;
        if !cfg.is_sealed() {
            return quote! {};
        }
        let crate_path = &cfg.crate_path;
        let table = &cfg.table;
        let names: Vec<&String> = ::std::iter::once(&cfg.pk)
            .chain(&cfg.fixed)
            .chain(&cfg.owner_sealed)
            .collect();
        let idents: Vec<Ident> = names
            .iter()
            .map(|n| Ident::new(n, Span::call_site()))
            .collect();
        quote! {
            pub fn replicate_seal_message(
                &self,
            ) -> #crate_path::anyhow::Result<::std::vec::Vec<u8>> {
                #crate_path::replicate_table::seal_message(
                    #table,
                    &[ #( (#names, #crate_path::serde_json::to_value(&self.#idents)?), )* ],
                    &self.sealed_by,
                    &self.sealed_at,
                )
            }
        }
    }

    fn seal_guard(&self) -> TokenStream2 {
        let cfg = &self.cfg;
        if !cfg.is_sealed() {
            return quote! {};
        }
        let crate_path = &cfg.crate_path;
        let table = &cfg.table;
        let pk_ident = &self.pk_ident;
        quote! {
            if !row.replicate_seal_message().is_ok_and(|message| {
                #crate_path::replicate_table::seal_holds(conn, &row.sealed_by, &message, &row.seal)
            }) {
                #crate_path::replicate_table::audit_reject(#table, &row.#pk_ident, "row seal did not verify");
                continue;
            }
        }
    }

    fn ca_signature_guard(&self) -> TokenStream2 {
        let cfg = &self.cfg;
        if !cfg.is_ca_signed() {
            return quote! {};
        }
        let crate_path = &cfg.crate_path;
        let table = &cfg.table;
        let pk_ident = &self.pk_ident;
        quote! {
            if !row.ca_signature_holds(conn) {
                #crate_path::replicate_table::audit_reject(#table, &row.#pk_ident, "CA signature did not verify");
                continue;
            }
        }
    }

    fn fixed_guard(&self) -> syn::Result<TokenStream2> {
        let cfg = &self.cfg;
        if cfg.fixed.is_empty() {
            return Ok(quote! {
                let __owner: ::std::option::Option<()> = ::std::option::Option::None;
            });
        }
        let crate_path = &cfg.crate_path;
        let table = &cfg.table;
        let pk_ident = &self.pk_ident;
        let columns: Vec<&str> = cfg.fixed_columns().collect();
        let owner_columns: Vec<&str> = cfg.owner_columns().collect();
        let var = |c: &str| Ident::new(&format!("__local_{c}"), Span::call_site());
        let vars: Vec<Ident> = columns.iter().map(|c| var(c)).collect();
        let fixed_idents: Vec<Ident> = cfg
            .fixed
            .iter()
            .map(|c| Ident::new(c, Span::call_site()))
            .collect();
        let fixed_vars: Vec<Ident> = cfg.fixed.iter().map(|c| var(c)).collect();
        let owner_vars: Vec<Ident> = owner_columns.iter().map(|c| var(c)).collect();
        let tys = self.tys_of(&columns)?;
        let idx: Vec<syn::Index> = (0..columns.len()).map(syn::Index::from).collect();
        let select_sql = format!(
            "SELECT {} FROM {table} WHERE {} = ?1",
            columns.join(", "),
            cfg.pk
        );
        let refuse = quote! {
            #crate_path::replicate_table::audit_reject(
                #table,
                &row.#pk_ident,
                "peer change to immutable fields refused",
            );
            continue;
        };
        let owner_tys = self.tys_of(&owner_columns)?;
        let (matching, conflicting) = self.seal_arms(&owner_vars, refuse);
        Ok(quote! {
            let __local = conn
                .query_row(#select_sql, #crate_path::rusqlite::params![row.#pk_ident], |r| {
                    ::std::result::Result::Ok(( #( r.get::<_, #tys>(#idx)?, )* ))
                })
                .optional()?;
            let __owner: ::std::option::Option<( #( #owner_tys, )* )> = match __local {
                ::std::option::Option::None => ::std::option::Option::None,
                ::std::option::Option::Some(( #( #vars, )* ))
                    if #( row.#fixed_idents == #fixed_vars )&&* => { #matching }
                ::std::option::Option::Some(( #( #vars, )* )) => { #conflicting }
            };
        })
    }

    fn seal_arms(
        &self,
        owner_vars: &[Ident],
        refuse: TokenStream2,
    ) -> (TokenStream2, TokenStream2) {
        let cfg = &self.cfg;
        let crate_path = &cfg.crate_path;
        let table = &cfg.table;
        let pk_ident = &self.pk_ident;
        let keep_local_owner = quote! { ::std::option::Option::Some(( #( #owner_vars, )* )) };
        let flags: Vec<Ident> = cfg
            .owner_sealed
            .iter()
            .map(|f| Ident::new(f, Span::call_site()))
            .collect();
        let local_flags: Vec<Ident> = cfg
            .owner_sealed
            .iter()
            .map(|f| Ident::new(&format!("__local_{f}"), Span::call_site()))
            .collect();
        let only_raises_flags = if flags.is_empty() {
            quote! { false }
        } else {
            quote! {
                ( #( (row.#flags && !#local_flags) )||* ) && ( #( (row.#flags || !#local_flags) )&&* )
            }
        };
        if cfg.is_sealed() {
            (
                quote! {
                    let __only_raises_flags = #only_raises_flags;
                    if row.sealed_by != __local_sealed_by && !__only_raises_flags {
                        #crate_path::replicate_table::audit_reject(
                            #table,
                            &row.#pk_ident,
                            "re-seal by a member other than the original sealer refused",
                        );
                        continue;
                    }
                    if #crate_path::replicate_table::seal_is_earlier(
                        (&__local_sealed_at, &__local_sealed_by),
                        (&row.sealed_at, &row.sealed_by),
                    ) {
                        ::std::option::Option::None
                    } else {
                        #keep_local_owner
                    }
                },
                refuse,
            )
        } else {
            (keep_local_owner, refuse)
        }
    }

    fn max_on_skip(&self) -> TokenStream2 {
        let cfg = &self.cfg;
        let crate_path = &cfg.crate_path;
        let pk_ident = &self.pk_ident;
        let updates = cfg.max.iter().map(|f| {
            let ident = Ident::new(f, Span::call_site());
            let sql = format!(
                "UPDATE {} SET {f} = MAX({f}, ?2) WHERE {} = ?1",
                cfg.table, cfg.pk
            );
            quote! {
                conn.execute(#sql, #crate_path::rusqlite::params![row.#pk_ident, row.#ident])?;
            }
        });
        quote! { #( #updates )* }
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
        let seal_guard = self.seal_guard();
        let ca_signature_guard = self.ca_signature_guard();
        let fixed_guard = self.fixed_guard()?;
        let max_on_skip = self.max_on_skip();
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
                    #seal_guard
                    #ca_signature_guard
                    #fixed_guard
                    let existing: ::std::option::Option<::std::string::String> = conn
                        .query_row(#lww_select_sql, #lww_lookup_params, |r| r.get(0))
                        .optional()?;
                    if let ::std::option::Option::Some(local) = &existing
                        && !#crate_path::replicate_table::lww_str_is_newer(&row.#lww_ident, local)
                    {
                        #max_on_skip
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

fn expand_replicated(input: &DeriveInput, list: &syn::MetaList) -> syn::Result<TokenStream2> {
    let replication = ReplicationAttr::new(input, list)?;
    let crate_path = &replication.cfg.crate_path;
    let ty = replication.ty;
    let table = &replication.cfg.table;
    let export_fn = replication.export_fn();
    let seal_method = replication.seal_method();
    let merge_fn = replication.merge_fn()?;
    let peer_delete = replication.peer_delete();
    let signed_entity = if replication.cfg.is_sealed() {
        quote! {
            #crate_path::inventory::submit! {
                #crate_path::SignedEntity { name: #table }
            }
        }
    } else {
        quote! {}
    };
    let on_apply = replication.cfg.on_apply.as_ref().map(|apply| {
        quote! {
            #crate_path::inventory::submit! {
                #crate_path::ReplicatedApplyHook { table: #table, apply: #apply }
            }
        }
    });
    let key_literals: Vec<&String> = ::std::iter::once(&replication.cfg.pk)
        .chain(replication.cfg.unique.as_ref())
        .collect();
    Ok(quote! {
        const _: () = {
            impl #ty {
                #export_fn

                #merge_fn

                #seal_method
            }

            #crate_path::inventory::submit! {
                #crate_path::ReplicatedRegistration {
                    name: #table,
                    export: #ty::__replicate_export,
                    merge: #ty::__replicate_merge,
                    keys: &[ #( #key_literals ),* ],
                    peer_delete: #peer_delete,
                    unhashed: &[],
                }
            }

            #signed_entity
            #on_apply
        };
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded(list: &TokenStream2, fields: &TokenStream2) -> String {
        let input: DeriveInput = syn::parse2(quote! { pub struct Mount { #fields } }).unwrap();
        let list: syn::MetaList = syn::parse2(quote! { replicate(crate = ::orca, #list) }).unwrap();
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
        assert!(!out.contains("ReplicatedRegistration"), "{out}");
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

    #[test]
    fn lww_still_registers_last_writer_wins() {
        let out = expanded(
            &quote! { table = "things", lww = "updated_at" },
            &quote! { id: String, updated_at: String },
        );
        assert!(out.contains("ReplicatedRegistration"), "{out}");
        assert!(!out.contains("ConsistentTable"), "{out}");
    }
}
