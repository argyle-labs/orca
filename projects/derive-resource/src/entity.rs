use crate::endpoint_resource::pascal;
use crate::{assignments, insert_sql, named_fields, replicate_string};
use derive_support::parse_path;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::{DeriveInput, Ident, MetaNameValue, Token, punctuated::Punctuated};

fn name_values(attr: &syn::Attribute) -> syn::Result<Punctuated<MetaNameValue, Token![,]>> {
    attr.parse_args_with(Punctuated::<MetaNameValue, Token![,]>::parse_terminated)
}

fn key(nv: &MetaNameValue) -> String {
    nv.path
        .get_ident()
        .map(ToString::to_string)
        .unwrap_or_default()
}

fn crate_path(input: &DeriveInput) -> syn::Result<syn::Path> {
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("entity")) {
        for nv in &name_values(attr)? {
            if key(nv) == "crate" {
                return parse_path(&nv.value);
            }
        }
    }
    Ok(syn::parse_quote!(::db))
}

struct Columns {
    idents: Vec<Ident>,
    names: Vec<String>,
}

impl Columns {
    fn of(input: &DeriveInput, derive: &str) -> syn::Result<Self> {
        let idents: Vec<Ident> = named_fields(input, derive)?
            .iter()
            .filter_map(|f| f.ident.clone())
            .collect();
        let names = idents.iter().map(ToString::to_string).collect();
        Ok(Self { idents, names })
    }

    fn require(&self, ty: &Ident, role: &str, name: &str) -> syn::Result<Ident> {
        self.names
            .iter()
            .position(|n| n == name)
            .and_then(|i| self.idents.get(i).cloned())
            .ok_or_else(|| {
                syn::Error::new_spanned(ty, format!("#[entity] {role} '{name}' is not a field"))
            })
    }
}

pub(crate) fn expand_from_row(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let crate_path = crate_path(input)?;
    let ty = &input.ident;
    let columns = Columns::of(input, "FromRow")?;
    let idents = &columns.idents;
    let indices = 0..idents.len();
    Ok(quote! {
        impl #crate_path::FromRow for #ty {
            fn from_row(row: &#crate_path::SqlRow<'_>) -> ::std::result::Result<Self, #crate_path::DbError> {
                ::std::result::Result::Ok(Self {
                    #( #idents: row.get(#indices)?, )*
                })
            }
        }
    })
}

struct EntityAttr {
    table: String,
    pk: String,
}

fn entity_attr(input: &DeriveInput) -> syn::Result<EntityAttr> {
    let mut table = None;
    let mut pk = None;
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("entity")) {
        for nv in &name_values(attr)? {
            match key(nv).as_str() {
                "table" => table = Some(replicate_string(&nv.value)?),
                "pk" => pk = Some(replicate_string(&nv.value)?),
                "crate" => {}
                other => {
                    return Err(syn::Error::new_spanned(
                        &nv.path,
                        format!("unknown #[entity] key '{other}'"),
                    ));
                }
            }
        }
    }
    Ok(EntityAttr {
        table: table
            .ok_or_else(|| syn::Error::new(Span::call_site(), "#[entity] requires `table`"))?,
        pk: pk.unwrap_or_else(|| "id".to_owned()),
    })
}

struct Relation {
    name: Ident,
    entity: syn::Path,
    fk: Ident,
    references: Option<Ident>,
}

fn relations(input: &DeriveInput, kind: &str) -> syn::Result<Vec<Relation>> {
    let mut out = Vec::new();
    for attr in input.attrs.iter().filter(|a| a.path().is_ident(kind)) {
        let mut name = None;
        let mut entity = None;
        let mut fk = None;
        let mut references = None;
        for nv in &name_values(attr)? {
            match key(nv).as_str() {
                "name" => name = Some(format_ident!("{}", replicate_string(&nv.value)?)),
                "entity" => entity = Some(parse_path(&nv.value)?),
                "fk" => fk = Some(format_ident!("{}", replicate_string(&nv.value)?)),
                "references" => {
                    references = Some(format_ident!("{}", replicate_string(&nv.value)?));
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        &nv.path,
                        format!("unknown #[{kind}] key '{other}'"),
                    ));
                }
            }
        }
        let missing =
            |what: &str| syn::Error::new_spanned(attr, format!("#[{kind}] requires `{what}`"));
        out.push(Relation {
            name: name.ok_or_else(|| missing("name"))?,
            entity: entity.ok_or_else(|| missing("entity"))?,
            fk: fk.ok_or_else(|| missing("fk"))?,
            references,
        });
    }
    Ok(out)
}

fn has_many_loader(crate_path: &syn::Path, pk: &Ident, rel: &Relation) -> TokenStream2 {
    let Relation {
        name, entity, fk, ..
    } = rel;
    let loader = format_ident!("load_{name}");
    let fk_name = fk.to_string();
    quote! {
        pub fn #loader(
            ex: &impl #crate_path::Exec,
            parents: &[Self],
        ) -> ::std::result::Result<::std::vec::Vec<::std::vec::Vec<#entity>>, #crate_path::DbError> {
            let mut grouped: ::std::vec::Vec<::std::vec::Vec<#entity>> =
                parents.iter().map(|_| ::std::vec::Vec::new()).collect();
            if parents.is_empty() {
                return ::std::result::Result::Ok(grouped);
            }
            let sql = #crate_path::in_list_sql(
                <#entity as #crate_path::Entity>::SELECT.as_str(),
                #fk_name,
                parents.len(),
            );
            let keys: ::std::vec::Vec<#crate_path::Value<'_>> = parents
                .iter()
                .map(|p| #crate_path::ToValue::value(&p.#pk))
                .collect();
            let position: ::std::collections::HashMap<_, usize> = parents
                .iter()
                .enumerate()
                .map(|(i, p)| (&p.#pk, i))
                .collect();
            for child in ex.query_text::<#entity>(&sql, &keys)? {
                if let ::std::option::Option::Some(slot) = position
                    .get(&child.#fk)
                    .copied()
                    .and_then(|i| grouped.get_mut(i))
                {
                    slot.push(child);
                }
            }
            ::std::result::Result::Ok(grouped)
        }
    }
}

fn belongs_to_loader(crate_path: &syn::Path, rel: &Relation) -> TokenStream2 {
    let Relation {
        name,
        entity,
        fk,
        references,
    } = rel;
    let loader = format_ident!("load_{name}");
    let parent_key = references.as_ref().unwrap_or(fk);
    let parent_key_name = parent_key.to_string();
    quote! {
        pub fn #loader(
            ex: &impl #crate_path::Exec,
            children: &[Self],
        ) -> ::std::result::Result<::std::vec::Vec<::std::option::Option<#entity>>, #crate_path::DbError> {
            if children.is_empty() {
                return ::std::result::Result::Ok(::std::vec::Vec::new());
            }
            let sql = #crate_path::in_list_sql(
                <#entity as #crate_path::Entity>::SELECT.as_str(),
                #parent_key_name,
                children.len(),
            );
            let keys: ::std::vec::Vec<#crate_path::Value<'_>> = children
                .iter()
                .map(|c| #crate_path::ToValue::value(&c.#fk))
                .collect();
            let parents: ::std::collections::HashMap<_, #entity> = ex
                .query_text::<#entity>(&sql, &keys)?
                .into_iter()
                .map(|p| (::std::clone::Clone::clone(&p.#parent_key), p))
                .collect();
            ::std::result::Result::Ok(
                children
                    .iter()
                    .map(|c| parents.get(&c.#fk).cloned())
                    .collect(),
            )
        }
    }
}

pub(crate) fn expand_entity(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let crate_path = crate_path(input)?;
    let ty = &input.ident;
    let vis = &input.vis;
    let attr = entity_attr(input)?;
    let columns = Columns::of(input, "Entity")?;
    let pk_ident = columns.require(ty, "pk", &attr.pk)?;
    let table = &attr.table;
    let pk = &attr.pk;
    let names = &columns.names;
    let idents = &columns.idents;
    let csv = names.join(", ");
    let select = format!("SELECT {csv} FROM {table}");
    let find = format!("{select} WHERE {pk} = ?1");
    let insert = insert_sql(table, names);
    let upsert = format!(
        "{insert} ON CONFLICT({pk}) DO UPDATE SET {}",
        assignments(names, &[pk])
    );
    let pk_slot = names.iter().position(|n| n == pk).unwrap_or_default() + 1;
    let update = format!(
        "UPDATE {table} SET {} WHERE {pk} = ?{pk_slot}",
        names
            .iter()
            .enumerate()
            .filter(|(_, n)| *n != pk)
            .map(|(i, n)| format!("{n} = ?{}", i + 1))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let delete = format!("DELETE FROM {table} WHERE {pk} = ?1");
    let col_ty = format_ident!("{ty}Col");
    let variants: Vec<Ident> = names
        .iter()
        .map(|n| format_ident!("{}", pascal(n)))
        .collect();
    let has_many: Vec<TokenStream2> = relations(input, "has_many")?
        .iter()
        .map(|rel| has_many_loader(&crate_path, &pk_ident, rel))
        .collect();
    let belongs_to: Vec<TokenStream2> = relations(input, "belongs_to")?
        .iter()
        .map(|rel| belongs_to_loader(&crate_path, rel))
        .collect();
    Ok(quote! {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #vis enum #col_ty {
            #( #variants, )*
        }

        impl #crate_path::Column for #col_ty {
            fn name(self) -> &'static str {
                match self {
                    #( Self::#variants => #names, )*
                }
            }
        }

        impl #crate_path::Entity for #ty {
            type Col = #col_ty;
            const TABLE: &'static str = #table;
            const PK: &'static str = #pk;
            const COLUMNS: &'static [&'static str] = &[ #( #names ),* ];
            const SELECT: #crate_path::Sql = #crate_path::Sql::from_static(#select);
            const FIND: #crate_path::Sql = #crate_path::Sql::from_static(#find);
            const INSERT: #crate_path::Sql = #crate_path::Sql::from_static(#insert);
            const UPSERT: #crate_path::Sql = #crate_path::Sql::from_static(#upsert);
            const UPDATE: #crate_path::Sql = #crate_path::Sql::from_static(#update);
            const DELETE: #crate_path::Sql = #crate_path::Sql::from_static(#delete);

            fn with_values<R>(&self, f: impl FnOnce(&[#crate_path::Value<'_>]) -> R) -> R {
                f(&[ #( #crate_path::ToValue::value(&self.#idents), )* ])
            }

            fn with_pk<R>(&self, f: impl FnOnce(#crate_path::Value<'_>) -> R) -> R {
                f(#crate_path::ToValue::value(&self.#pk_ident))
            }
        }

        impl #ty {
            #( #has_many )*
            #( #belongs_to )*
        }
    })
}
