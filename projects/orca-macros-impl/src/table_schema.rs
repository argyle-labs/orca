use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, quote};
use syn::{DeriveInput, Expr, ExprLit, Lit, LitStr, Meta};

use crate::plugin_struct::{named_fields_mut, split_orca_metas};
use crate::sql_row::{TableRowParts, table_row};

#[derive(Default)]
struct ColumnKeys {
    key: bool,
    unique: bool,
    index: bool,
    optional: bool,
    drop: bool,
    references: Option<syn::Path>,
    default: Option<ColumnDefault>,
    was: Option<LitStr>,
}

enum ColumnDefault {
    Now,
    Sql(String),
}

const KEYS: &str = "key, unique, index, optional, drop, references = Type, default = <literal or now>, was = \"old\"";

impl ColumnKeys {
    fn claim(&mut self, meta: Meta) -> syn::Result<Option<Meta>> {
        match &meta {
            Meta::Path(p) if p.is_ident("key") => self.key = true,
            Meta::Path(p) if p.is_ident("unique") => self.unique = true,
            Meta::Path(p) if p.is_ident("index") => self.index = true,
            Meta::Path(p) if p.is_ident("optional") => self.optional = true,
            Meta::Path(p) if p.is_ident("drop") => self.drop = true,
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
                    &meta,
                    format!("a table column takes only: {KEYS}"),
                ));
            }
        }
        Ok(None)
    }
}

fn column_default(value: &Expr) -> syn::Result<ColumnDefault> {
    let sql = match value {
        Expr::Path(p) if p.path.is_ident("now") => return Ok(ColumnDefault::Now),
        Expr::Lit(ExprLit { lit, .. }) => match lit {
            Lit::Bool(b) => u8::from(b.value).to_string(),
            Lit::Int(i) => i.base10_digits().to_owned(),
            Lit::Float(f) => f.base10_digits().to_owned(),
            Lit::Str(s) => format!("'{}'", s.value().replace('\'', "''")),
            _ => {
                return Err(syn::Error::new_spanned(
                    value,
                    "expected a bool, number or string",
                ));
            }
        },
        _ => {
            return Err(syn::Error::new_spanned(
                value,
                "expected a literal or `now`",
            ));
        }
    };
    Ok(ColumnDefault::Sql(sql))
}

pub(crate) fn expand(table: &LitStr, mut input: DeriveInput) -> syn::Result<TokenStream2> {
    let db = crate::crate_path("db");
    let mut schema = Vec::new();
    let mut dropped = Vec::new();
    let mut columns = Vec::new();
    let mut reads = Vec::new();
    let mut written = Vec::new();
    let mut key_field = None;
    let mut fields = 0;
    for field in named_fields_mut(&mut input) {
        fields += 1;
        let mut keys = ColumnKeys::default();
        split_orca_metas(&mut field.attrs, |meta| keys.claim(meta))?;
        let ident = field
            .ident
            .clone()
            .ok_or_else(|| syn::Error::new_spanned(&*field, "a table needs named fields"))?;
        let name = ident.to_string();
        if keys.drop {
            reads.push(quote!(#ident: ::core::default::Default::default()));
            dropped.push(name);
            continue;
        }
        if keys.key {
            if key_field.is_some() {
                return Err(syn::Error::new_spanned(
                    &ident,
                    "a table has one `key` field",
                ));
            }
            key_field = Some(ident.clone());
        }
        let ty = &field.ty;
        let ColumnKeys {
            key,
            unique,
            index,
            optional,
            ..
        } = keys;
        let references = keys.references.map_or_else(
            || quote!(::core::option::Option::None),
            |target| quote!(::core::option::Option::Some(&<#target as #db::schema::Declared>::SCHEMA)),
        );
        let default = match &keys.default {
            None => quote!(::core::option::Option::None),
            Some(ColumnDefault::Now) => quote!(::core::option::Option::Some(#db::schema::NOW)),
            Some(ColumnDefault::Sql(sql)) => quote!(::core::option::Option::Some(#sql)),
        };
        let was = keys.was.map_or_else(
            || quote!(::core::option::Option::None),
            |was| quote!(::core::option::Option::Some(#was)),
        );
        schema.push(quote! {
            #db::schema::ColumnSchema {
                name: #name,
                kind: <#ty as #db::schema::Column>::KIND,
                nullable: #optional || <#ty as #db::schema::Column>::NULLABLE,
                key: #key,
                unique: #unique,
                index: #index,
                references: #references,
                default: #default,
                was: #was,
            }
        });
        reads.push(quote!(#ident: row.get(#name)?));
        if !matches!(keys.default, Some(ColumnDefault::Now)) {
            written.push(ident);
        }
        columns.push(name);
    }
    if fields == 0 {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "a table needs a struct with named fields",
        ));
    }
    let key_field = key_field
        .ok_or_else(|| syn::Error::new_spanned(&input.ident, "a table needs one `key` field"))?;
    let ident = &input.ident;
    let row = table_row(
        &db,
        ident,
        &TableRowParts {
            table: table.value(),
            key: key_field.to_string(),
            key_field: key_field.clone(),
            columns,
            reads,
            written,
        },
    );
    let input = input.to_token_stream();
    Ok(quote! {
        #input

        impl #db::schema::Declared for #ident {
            const SCHEMA: #db::schema::TableSchema = #db::schema::TableSchema {
                name: #table,
                columns: &[#(#schema),*],
                dropped: &[#(#dropped),*],
            };
        }

        #db::schema::inventory::submit! {
            #db::schema::Registered(&<#ident as #db::schema::Declared>::SCHEMA)
        }

        #row
    })
}
