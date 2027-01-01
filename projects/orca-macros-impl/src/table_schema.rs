use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, quote};
use syn::punctuated::Punctuated;
use syn::{DeriveInput, Expr, ExprLit, Lit, LitStr, Meta, MetaList, Token};

use crate::plugin_struct::{named_fields_mut, split_orca_metas};
use crate::sql_row::{TableRowParts, table_row};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColumnRole {
    Key,
    Auto,
    Unique,
    Index,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Nulls {
    #[default]
    FromType,
    Optional,
    Clear,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum OnDelete {
    #[default]
    Restrict,
    Cascade,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Paging {
    #[default]
    Unsorted,
    Keyset,
}

#[derive(Default)]
struct ColumnKeys {
    constraint: Option<ColumnRole>,
    nulls: Nulls,
    drop: bool,
    references: Option<syn::Path>,
    on_delete: OnDelete,
    default: Option<ColumnDefault>,
    was: Option<LitStr>,
    assigned: bool,
    paging: Paging,
    search: Search,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Search {
    #[default]
    Off,
    On,
}

enum ColumnDefault {
    Now,
    Sql(String),
    Expression(String),
}

const KEYS: &str = "one of key, unique, index or filter, sort, search, auto (the store assigns it; with key, an autoincrement key), optional, clear, drop, references = Type, cascade, default = <literal, now or sql(\"(...)\")>, was = \"old\"";

impl ColumnKeys {
    fn constrain(&mut self, meta: &Meta, constraint: ColumnRole) -> syn::Result<()> {
        if self.constraint.replace(constraint).is_some() {
            return Err(syn::Error::new_spanned(
                meta,
                "a column takes one of `key`, `unique` or `index`",
            ));
        }
        Ok(())
    }

    fn claim(&mut self, meta: &Meta) -> syn::Result<Option<Meta>> {
        match meta {
            Meta::Path(p) if p.is_ident("key") => self.constrain(meta, ColumnRole::Key)?,
            Meta::Path(p) if p.is_ident("unique") => self.constrain(meta, ColumnRole::Unique)?,
            Meta::Path(p) if p.is_ident("index") || p.is_ident("filter") => {
                self.constrain(meta, ColumnRole::Index)?;
            }
            Meta::Path(p) if p.is_ident("sort") => self.paging = Paging::Keyset,
            Meta::Path(p) if p.is_ident("search") => self.search = Search::On,
            Meta::Path(p) if p.is_ident("optional") => {
                if self.nulls == Nulls::FromType {
                    self.nulls = Nulls::Optional;
                }
            }
            Meta::Path(p) if p.is_ident("clear") => self.nulls = Nulls::Clear,
            Meta::Path(p) if p.is_ident("drop") => self.drop = true,
            Meta::Path(p) if p.is_ident("cascade") => self.on_delete = OnDelete::Cascade,
            Meta::Path(p) if p.is_ident("auto") => self.assigned = true,
            Meta::NameValue(nv) if nv.path.is_ident("references") => {
                self.references = Some(crate::parse_path(&nv.value)?);
            }
            Meta::NameValue(nv) if nv.path.is_ident("was") => {
                self.was = Some(crate::lit_str(&nv.value)?);
            }
            Meta::NameValue(nv) if nv.path.is_ident("default") => {
                self.default = Some(column_default(&nv.value)?);
            }
            Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => {
                return Err(syn::Error::new_spanned(
                    meta,
                    format!("a table column takes only: {KEYS}"),
                ));
            }
        }
        Ok(None)
    }
}

fn column_default(value: &Expr) -> syn::Result<ColumnDefault> {
    if let Expr::Path(p) = value
        && p.path.is_ident("now")
    {
        return Ok(ColumnDefault::Now);
    }
    if let Expr::Call(call) = value
        && let Expr::Path(f) = &*call.func
        && f.path.is_ident("sql")
        && let [expression] = call.args.iter().collect::<Vec<_>>()[..]
    {
        let sql = crate::lit_str(expression)?.value();
        if !(sql.starts_with('(') && sql.ends_with(')')) {
            return Err(syn::Error::new_spanned(
                expression,
                "a `sql(...)` default is a parenthesised SQL expression",
            ));
        }
        return Ok(ColumnDefault::Expression(sql));
    }
    let Expr::Lit(ExprLit { lit, .. }) = value else {
        return Err(syn::Error::new_spanned(
            value,
            "expected a literal or `now`",
        ));
    };
    let sql = if let Lit::Bool(b) = lit {
        u8::from(b.value).to_string()
    } else if let Lit::Int(i) = lit {
        i.base10_digits().to_owned()
    } else if let Lit::Float(f) = lit {
        f.base10_digits().to_owned()
    } else if let Lit::Str(s) = lit {
        format!("'{}'", s.value().replace('\'', "''"))
    } else {
        return Err(syn::Error::new_spanned(
            value,
            "expected a bool, number or string",
        ));
    };
    Ok(ColumnDefault::Sql(sql))
}

fn string_list(value: &Expr) -> syn::Result<Vec<LitStr>> {
    let Expr::Array(array) = value else {
        return Err(syn::Error::new_spanned(
            value,
            "expected a list of column names, such as `[\"a\", \"b\"]`",
        ));
    };
    array.elems.iter().map(crate::lit_str).collect()
}

fn index_schema(db: &TokenStream2, list: &MetaList) -> syn::Result<TokenStream2> {
    let mut name = None;
    let mut columns = Vec::new();
    let mut unique = false;
    let mut filter = quote!(::core::option::Option::None);
    for meta in list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)? {
        match &meta {
            Meta::NameValue(nv) if nv.path.is_ident("name") => {
                name = Some(crate::lit_str(&nv.value)?);
            }
            Meta::NameValue(nv) if nv.path.is_ident("columns") => {
                columns = string_list(&nv.value)?;
            }
            Meta::NameValue(nv) if nv.path.is_ident("filter") => {
                let sql = crate::lit_str(&nv.value)?;
                filter = quote!(::core::option::Option::Some(#sql));
            }
            Meta::Path(p) if p.is_ident("unique") => unique = true,
            Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => {
                return Err(syn::Error::new_spanned(
                    &meta,
                    "an index takes only: name = \"...\", columns = [\"...\"], unique, filter = \"...\"",
                ));
            }
        }
    }
    let name = name.ok_or_else(|| syn::Error::new_spanned(list, "an index needs a `name`"))?;
    if columns.is_empty() {
        return Err(syn::Error::new_spanned(list, "an index needs `columns`"));
    }
    Ok(quote! {
        #db::schema::IndexSchema {
            name: #name,
            columns: &[#(#columns),*],
            unique: #unique,
            filter: #filter,
        }
    })
}

fn trigger_schema(db: &TokenStream2, list: &MetaList) -> syn::Result<TokenStream2> {
    let mut name = None;
    let mut sql = None;
    for meta in list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)? {
        match &meta {
            Meta::NameValue(nv) if nv.path.is_ident("name") => {
                name = Some(crate::lit_str(&nv.value)?);
            }
            Meta::NameValue(nv) if nv.path.is_ident("sql") => {
                sql = Some(crate::lit_str(&nv.value)?);
            }
            Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => {
                return Err(syn::Error::new_spanned(
                    &meta,
                    "a trigger takes only: name = \"...\", sql = \"CREATE TRIGGER ...\"",
                ));
            }
        }
    }
    let name = name.ok_or_else(|| syn::Error::new_spanned(list, "a trigger needs a `name`"))?;
    let sql = sql.ok_or_else(|| syn::Error::new_spanned(list, "a trigger needs its `sql`"))?;
    Ok(quote! {
        #db::schema::TriggerSchema { name: #name, sql: #sql }
    })
}

fn option_inner(ty: &syn::Type) -> Option<&syn::Type> {
    let syn::Type::Path(path) = ty else {
        return None;
    };
    let last = path.path.segments.last()?;
    if last.ident != "Option" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    if let syn::GenericArgument::Type(inner) = args.args.first()? {
        Some(inner)
    } else {
        None
    }
}

#[derive(Default)]
struct TableParts {
    changes: Vec<(syn::Ident, syn::Type, String)>,
    renamed_from: Vec<String>,
    schema: Vec<TokenStream2>,
    dropped: Vec<String>,
    columns: Vec<String>,
    reads: Vec<(syn::Ident, Option<String>)>,
    written: Vec<syn::Ident>,
    keys: Vec<syn::Ident>,
    table_key: Vec<String>,
    sorted: Vec<String>,
    searched: Vec<String>,
    unique: Vec<String>,
    references: Vec<(syn::Path, String)>,
}

fn optional_tokens<T: ToTokens>(value: Option<T>) -> TokenStream2 {
    value.map_or_else(
        || quote!(::core::option::Option::None),
        |value| quote!(::core::option::Option::Some(#value)),
    )
}

impl TableParts {
    fn listed(&mut self, name: &str, keys: &ColumnKeys) {
        if keys.paging == Paging::Keyset {
            self.sorted.push(name.to_owned());
        }
        if keys.search == Search::On {
            self.searched.push(name.to_owned());
        }
        if keys.constraint == Some(ColumnRole::Unique) {
            self.unique.push(name.to_owned());
        }
    }

    fn claim_key(
        &mut self,
        ident: &syn::Ident,
        name: &str,
        keys: &mut ColumnKeys,
    ) -> syn::Result<bool> {
        if self.table_key.iter().any(|k| k == name) {
            if keys.constraint.is_some() {
                return Err(syn::Error::new_spanned(
                    ident,
                    "a column of the table's `key` takes no `key`, `unique` or `index`",
                ));
            }
            keys.constraint = Some(ColumnRole::Key);
        }
        let key = keys.constraint == Some(ColumnRole::Key);
        if key {
            if !self.table_key.is_empty() && !self.table_key.iter().any(|k| k == name) {
                return Err(syn::Error::new_spanned(
                    ident,
                    "the table declares its `key`; list this column there",
                ));
            }
            self.keys.push(ident.clone());
        }
        Ok(key)
    }

    fn add(&mut self, db: &TokenStream2, field: &mut syn::Field) -> syn::Result<()> {
        let mut keys = ColumnKeys::default();
        split_orca_metas(&mut field.attrs, |meta| keys.claim(&meta))?;
        let ident = field
            .ident
            .clone()
            .ok_or_else(|| syn::Error::new_spanned(&*field, "a table needs named fields"))?;
        let name = ident.to_string();
        if keys.drop {
            self.reads.push((ident, None));
            self.dropped.push(name);
            return Ok(());
        }
        let key = self.claim_key(&ident, &name, &mut keys)?;
        if key && keys.assigned {
            keys.constraint = Some(ColumnRole::Auto);
        }
        if let Some(target) = &keys.references {
            self.references.push((target.clone(), name.clone()));
            keys.constraint.get_or_insert(ColumnRole::Index);
        }
        self.listed(&name, &keys);
        let ty = &field.ty;
        let constraint = optional_tokens(keys.constraint.map(|constraint| {
            let variant = match constraint {
                ColumnRole::Key => quote!(Key),
                ColumnRole::Auto => quote!(Auto),
                ColumnRole::Unique => quote!(Unique),
                ColumnRole::Index => quote!(Index),
            };
            quote!(#db::schema::Constraint::#variant)
        }));
        let optional = keys.nulls == Nulls::Optional;
        let (references, cascade) = references(db, &ident, &keys)?;
        let assigned = keys.assigned
            || matches!(
                keys.default,
                Some(ColumnDefault::Now | ColumnDefault::Expression(_))
            );
        let default = optional_tokens(keys.default.map(|default| match default {
            ColumnDefault::Now => quote!(#db::schema::NOW),
            ColumnDefault::Sql(sql) | ColumnDefault::Expression(sql) => quote!(#sql),
        }));
        if let Some(was) = &keys.was {
            self.renamed_from.push(was.value());
        }
        let was = optional_tokens(keys.was);
        self.schema.push(quote! {
            #db::schema::ColumnSchema {
                name: #name,
                kind: <#ty as #db::schema::Column>::KIND,
                nullable: #optional || <#ty as #db::schema::Column>::NULLABLE,
                constraint: #constraint,
                references: #references,
                cascade: #cascade,
                check: <#ty as #db::schema::Column>::CHECK,
                default: #default,
                was: #was,
            }
        });
        let inner = option_inner(ty);
        let clear = keys.nulls == Nulls::Clear;
        if clear && inner.is_none() {
            return Err(syn::Error::new_spanned(
                ty,
                "`clear` needs an `Option` field",
            ));
        }
        if !key {
            let changed = inner.filter(|_| !clear).unwrap_or(ty).clone();
            self.changes.push((ident.clone(), changed, name.clone()));
        }
        self.reads.push((ident.clone(), Some(name.clone())));
        if !assigned {
            self.written.push(ident);
        }
        self.columns.push(name);
        Ok(())
    }
}

fn references(
    db: &TokenStream2,
    ident: &syn::Ident,
    keys: &ColumnKeys,
) -> syn::Result<(TokenStream2, bool)> {
    let cascade = keys.on_delete == OnDelete::Cascade;
    if cascade && keys.references.is_none() {
        return Err(syn::Error::new_spanned(
            ident,
            "`cascade` needs `references = Row`",
        ));
    }
    let references = optional_tokens(
        keys.references
            .as_ref()
            .map(|target| quote!(&<#target as #db::schema::DeclaredTable>::SCHEMA)),
    );
    Ok((references, cascade))
}

fn conflict_columns(list: &MetaList) -> syn::Result<Vec<String>> {
    let mut columns = Vec::new();
    for meta in list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)? {
        match &meta {
            Meta::NameValue(nv) if nv.path.is_ident("columns") => {
                columns = string_list(&nv.value)?.iter().map(LitStr::value).collect();
            }
            Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => {
                return Err(syn::Error::new_spanned(
                    &meta,
                    "a conflict takes only: columns = [\"...\"]",
                ));
            }
        }
    }
    if columns.is_empty() {
        return Err(syn::Error::new_spanned(list, "a conflict needs `columns`"));
    }
    Ok(columns)
}

#[derive(Default)]
struct Extras {
    indexes: Vec<TokenStream2>,
    triggers: Vec<TokenStream2>,
    conflict: Vec<String>,
}

fn extras_schema(db: &TokenStream2, extras: &[MetaList]) -> syn::Result<Extras> {
    let mut out = Extras::default();
    for extra in extras {
        if extra.path.is_ident("index") {
            out.indexes.push(index_schema(db, extra)?);
        } else if extra.path.is_ident("conflict") {
            out.conflict = conflict_columns(extra)?;
        } else {
            out.triggers.push(trigger_schema(db, extra)?);
        }
    }
    Ok(out)
}

fn changeable(
    db: &TokenStream2,
    ident: &syn::Ident,
    vis: &syn::Visibility,
    changes: &[(syn::Ident, syn::Type, String)],
) -> TokenStream2 {
    let changes_ident = quote::format_ident!("{ident}Changes");
    let change_fields = changes
        .iter()
        .map(|(field, ty, _)| quote!(pub #field: ::core::option::Option<#ty>));
    let change_values = changes.iter().map(|(field, _, name)| {
        quote! {
            if let ::core::option::Option::Some(value) = &changes.#field {
                out.push((#name, #db::table::value(value)?));
            }
        }
    });
    quote! {
        #[derive(Debug, Clone, Default)]
        #vis struct #changes_ident {
            #(#change_fields),*
        }

        impl #db::table::Changeable for #ident {
            type Changes = #changes_ident;

            fn changed(
                changes: &#changes_ident,
            ) -> #db::table::sqlite::Result<::std::vec::Vec<(&'static str, #db::table::SqlValue)>> {
                let mut out = ::std::vec::Vec::new();
                #(#change_values)*
                ::std::result::Result::Ok(out)
            }
        }
    }
}

fn locked_columns(lock: &toml::Table, table: &str) -> Vec<String> {
    lock.get("table")
        .and_then(|tables| tables.get(table))
        .and_then(|locked| locked.get("columns"))
        .and_then(toml::Value::as_array)
        .map(|columns| {
            columns
                .iter()
                .filter_map(|c| c.get("name").and_then(toml::Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn kept_by_the_lock(table: &LitStr, parts: &TableParts) -> syn::Result<()> {
    let Some(crate::SchemaLock { lock }) = crate::schema_lock() else {
        return Ok(());
    };
    for column in locked_columns(&lock, &table.value()) {
        let kept = parts.columns.contains(&column)
            || parts.dropped.contains(&column)
            || parts.renamed_from.contains(&column);
        if !kept {
            return Err(syn::Error::new_spanned(
                table,
                format!(
                    "column `{column}` is in schema.lock: keep its field, mark it `drop`, or rename it with `was = \"{column}\"`"
                ),
            ));
        }
    }
    Ok(())
}

fn keys_declared(
    table: &LitStr,
    row: &syn::Ident,
    keys: &[syn::Ident],
    table_key: &[String],
) -> syn::Result<()> {
    if keys.is_empty() {
        return Err(syn::Error::new_spanned(
            row,
            "a table needs one `key` field or a `key = [\"a\", \"b\"]`",
        ));
    }
    if !table_key.is_empty() && keys.len() != table_key.len() {
        return Err(syn::Error::new_spanned(
            table,
            "every column in the table's `key` must be a field",
        ));
    }
    if table_key.is_empty() && keys.len() > 1 {
        return Err(syn::Error::new_spanned(
            row,
            "a table has one `key` field; declare a composite key with `key = [\"a\", \"b\"]`",
        ));
    }
    Ok(())
}

fn columns_of(
    db: &TokenStream2,
    table_key: Option<&Expr>,
    input: &mut DeriveInput,
) -> syn::Result<TableParts> {
    let mut parts = TableParts {
        table_key: table_key
            .map(string_list)
            .transpose()?
            .unwrap_or_default()
            .iter()
            .map(LitStr::value)
            .collect(),
        ..TableParts::default()
    };
    let mut fields = 0;
    for field in named_fields_mut(input) {
        fields += 1;
        parts.add(db, field)?;
    }
    if fields == 0 {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "a table needs a struct with named fields",
        ));
    }
    Ok(parts)
}

fn keyset_indexes(
    db: &TokenStream2,
    table: &LitStr,
    keys: &[syn::Ident],
    sorted: &[String],
) -> Vec<TokenStream2> {
    let key_names: Vec<String> = keys.iter().map(ToString::to_string).collect();
    sorted
        .iter()
        .map(|column| {
            let name = format!("{}_{column}_keyset", table.value());
            quote! {
                #db::schema::IndexSchema {
                    name: #name,
                    columns: &[#column, #(#key_names),*],
                    unique: false,
                    filter: ::core::option::Option::None,
                }
            }
        })
        .collect()
}

fn relations(
    db: &TokenStream2,
    ident: &syn::Ident,
    references: &[(syn::Path, String)],
) -> Vec<TokenStream2> {
    references
        .iter()
        .map(|(target, column)| {
            quote! {
                impl #db::table::relations::References<#target> for #ident {
                    const COLUMN: &'static str = #column;
                }
            }
        })
        .collect()
}

pub(crate) enum StoreKind {
    Persistent,
    Ephemeral(TokenStream2),
    Replicated {
        admit: bool,
        verify: bool,
        on_apply: bool,
    },
}

const STORE: &str = "expected `store = persistent`, `store = ephemeral`, `store = ephemeral(cap = N)`, `store = replicated` or `store = replicated(admit, verify, on_apply)`";

const DEFAULT_CAP: usize = 10_000;

fn named(arg: &Expr, name: &str) -> bool {
    matches!(arg, Expr::Path(p) if p.path.is_ident(name))
}

fn kind_of(value: &Expr) -> syn::Result<(&syn::Path, Vec<&Expr>)> {
    if let Expr::Path(p) = value {
        return Ok((&p.path, Vec::new()));
    }
    if let Expr::Call(call) = value
        && let Expr::Path(p) = &*call.func
    {
        return Ok((&p.path, call.args.iter().collect()));
    }
    Err(syn::Error::new_spanned(value, STORE))
}

fn ephemeral_cap(args: &[&Expr]) -> syn::Result<TokenStream2> {
    let mut cap = quote!(#DEFAULT_CAP);
    for arg in args {
        let Expr::Assign(assign) = arg else {
            return Err(syn::Error::new_spanned(arg, STORE));
        };
        if !named(&assign.left, "cap") {
            return Err(syn::Error::new_spanned(arg, STORE));
        }
        let right = &assign.right;
        cap = quote!(#right);
    }
    Ok(cap)
}

pub(crate) fn parse_store(value: &Expr) -> syn::Result<StoreKind> {
    if let Expr::Array(kinds) = value {
        let mut kinds = kinds.elems.iter();
        return match (kinds.next(), kinds.next()) {
            (Some(only), None) => parse_store(only),
            (_, Some(extra)) => Err(syn::Error::new_spanned(
                extra,
                "db::store keeps one kind per type; a second kind needs db::store to expose it",
            )),
            (None, None) => Err(syn::Error::new_spanned(value, STORE)),
        };
    }
    let (kind, args) = kind_of(value)?;
    if kind.is_ident("persistent") && args.is_empty() {
        return Ok(StoreKind::Persistent);
    }
    if kind.is_ident("ephemeral") {
        return Ok(StoreKind::Ephemeral(ephemeral_cap(&args)?));
    }
    if kind.is_ident("replicated") {
        if let Some(unknown) = args.iter().find(|arg| {
            !["admit", "verify", "on_apply"]
                .iter()
                .any(|n| named(arg, n))
        }) {
            return Err(syn::Error::new_spanned(unknown, STORE));
        }
        let has = |name: &str| args.iter().any(|arg| named(arg, name));
        return Ok(StoreKind::Replicated {
            admit: has("admit"),
            verify: has("verify"),
            on_apply: has("on_apply"),
        });
    }
    Err(syn::Error::new_spanned(value, STORE))
}

#[must_use]
pub(crate) fn snake_table(ident: &syn::Ident) -> String {
    let mut out = String::new();
    for (i, c) in ident.to_string().chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.extend(c.to_lowercase());
    }
    out
}

fn stored(
    db: &TokenStream2,
    ident: &syn::Ident,
    table: &LitStr,
    store: &StoreKind,
    searched: &[String],
) -> TokenStream2 {
    let (kind, cap) = match store {
        StoreKind::Persistent => (quote!(Persistent), quote!(0)),
        StoreKind::Ephemeral(cap) => (quote!(Ephemeral), cap.clone()),
        StoreKind::Replicated { .. } => (quote!(Replicated), quote!(0)),
    };
    let contract = crate::crate_path("contract");
    quote! {
        impl #db::store::Stored for #ident {
            type Kind = #db::store::#kind;
            const TABLES: &'static [&'static str] = &[#table];
            const SEARCH: &'static [&'static str] = &[#(#searched),*];
            const CAP: usize = #cap;

            fn validate(&self) -> ::core::result::Result<(), ::std::string::String> {
                #contract::rules::Validate::validate(self).map_err(|e| e.to_string())
            }
        }
    }
}

struct StoredRow<'a> {
    ident: &'a syn::Ident,
    table: &'a LitStr,
    keys: &'a [syn::Ident],
    written: &'a [syn::Ident],
    unique: &'a [String],
    searched: &'a [String],
}

fn store_tokens(db: &TokenStream2, row: &StoredRow<'_>, store: Option<&StoreKind>) -> TokenStream2 {
    let StoredRow { ident, table, .. } = *row;
    let registered = (!matches!(store, Some(StoreKind::Ephemeral(_)))).then(|| {
        quote! {
            #db::schema::inventory::submit! {
                #db::schema::RegisteredTable(&<#ident as #db::schema::DeclaredTable>::SCHEMA)
            }
        }
    });
    let declared = store.map(|store| stored(db, ident, table, store, row.searched));
    let consistent = match store {
        Some(StoreKind::Replicated {
            admit,
            verify,
            on_apply,
        }) => Some(replicated(db, row, (*admit, *verify, *on_apply))),
        Some(StoreKind::Persistent | StoreKind::Ephemeral(_)) | None => None,
    };
    quote! {
        #registered
        #declared
        #consistent
    }
}

fn replicated(db: &TokenStream2, row: &StoredRow<'_>, hooks: (bool, bool, bool)) -> TokenStream2 {
    let StoredRow {
        ident,
        table,
        keys,
        written,
        unique,
        ..
    } = *row;
    let (admit, verify, on_apply) = hooks;
    let key_names: Vec<String> = keys.iter().map(ToString::to_string).collect();
    let mutable: Vec<String> = written
        .iter()
        .map(ToString::to_string)
        .filter(|name| !key_names.contains(name))
        .collect();
    let some = |on: bool, hook: TokenStream2| {
        if on {
            quote!(::core::option::Option::Some(#hook))
        } else {
            quote!(::core::option::Option::None)
        }
    };
    let admit = if admit {
        quote!(::core::option::Option::Some(#db::store::admit_hook::<#ident>))
    } else {
        quote!(::core::option::Option::Some(#db::store::valid_hook::<#ident>))
    };
    let verify = some(verify, quote!(#db::store::verify_hook::<#ident>));
    let on_apply = some(on_apply, quote!(#db::store::apply_hook::<#ident>));
    quote! {
        #db::schema::inventory::submit! {
            #db::consistent::ConsistentTable {
                table: #table,
                key: <#ident as #db::table::TableRow>::KEY,
                columns: <#ident as #db::table::TableRow>::WRITTEN,
                mutable: &[#(#mutable),*],
                unique: &[#(&[#unique]),*],
                local: ::core::option::Option::None,
                on_apply: #on_apply,
                verify: #verify,
                admit: #admit,
                delete: #db::consistent::DeletePolicy::Verified,
                expires: ::core::option::Option::None,
                node_only_read: false,
            }
        }
    }
}

fn checked_columns(
    db: &TokenStream2,
    table: &LitStr,
    table_key: Option<&Expr>,
    conflict: &[String],
    input: &mut DeriveInput,
) -> syn::Result<TableParts> {
    let parts = columns_of(db, table_key, input)?;
    kept_by_the_lock(table, &parts)?;
    if let Some(unknown) = conflict.iter().find(|c| !parts.columns.contains(c)) {
        return Err(syn::Error::new_spanned(
            table,
            format!("conflict column `{unknown}` is not a column of the table"),
        ));
    }
    Ok(parts)
}

pub(crate) struct RowDecl<'a> {
    pub(crate) table: &'a LitStr,
    pub(crate) extras: &'a [MetaList],
    pub(crate) table_key: Option<&'a Expr>,
    pub(crate) store: Option<&'a Expr>,
}

pub(crate) fn expand(
    decl: &RowDecl<'_>,
    shape: Option<&crate::plugin_struct::PluginStructAttr>,
    mut input: DeriveInput,
) -> syn::Result<TokenStream2> {
    let RowDecl {
        table,
        extras,
        table_key,
        store,
    } = *decl;
    let store = store.map(parse_store).transpose()?;
    let db = crate::table_db_path();
    let Extras {
        indexes,
        triggers,
        conflict,
    } = extras_schema(&db, extras)?;
    let parts = checked_columns(&db, table, table_key, &conflict, &mut input)?;
    let TableParts {
        changes,
        renamed_from: _,
        schema,
        dropped,
        columns,
        reads,
        written,
        keys,
        table_key,
        sorted,
        searched,
        unique,
        references,
    } = parts;
    keys_declared(table, &input.ident, &keys, &table_key)?;
    let keyset = keyset_indexes(&db, table, &keys, &sorted);
    let relations = relations(&db, &input.ident, &references);
    let ident = &input.ident;
    let vis = &input.vis;
    let changeable = changeable(&db, ident, vis, &changes);
    let stored = store_tokens(
        &db,
        &StoredRow {
            ident,
            table,
            keys: &keys,
            written: &written,
            unique: &unique,
            searched: &searched,
        },
        store.as_ref(),
    );
    let row = table_row(
        &db,
        ident,
        &TableRowParts {
            vis: input.vis.clone(),
            table: table.value(),
            conflict,
            keys,
            columns,
            reads,
            written,
        },
    );
    let input = shape.map_or_else(
        || input.to_token_stream(),
        |shape| crate::plugin_struct::expand(shape, input.clone()),
    );
    Ok(quote! {
        #input

        impl #db::schema::DeclaredTable for #ident {
            const SCHEMA: #db::schema::TableSchema = #db::schema::TableSchema {
                name: #table,
                columns: &[#(#schema),*],
                dropped: &[#(#dropped),*],
                indexes: &[#(#indexes,)* #(#keyset),*],
                triggers: &[#(#triggers),*],
            };
        }

        #changeable

        #(#relations)*

        #stored

        #row
    })
}
