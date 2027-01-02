use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{Data, DeriveInput, Fields, LitStr};

struct TableAttr {
    name: LitStr,
    key: LitStr,
    resource: bool,
}

fn table(input: &DeriveInput) -> syn::Result<TableAttr> {
    let mut name = None;
    let mut key = None;
    let mut resource = false;
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("sql")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("table") {
                name = Some(meta.value()?.parse()?);
            } else if meta.path.is_ident("key") {
                key = Some(meta.value()?.parse()?);
            } else if meta.path.is_ident("resource") {
                resource = true;
            } else {
                return Err(meta.error("expected `table`, `key` or `resource`"));
            }
            Ok(())
        })?;
    }
    match (name, key) {
        (Some(name), Some(key)) => Ok(TableAttr {
            name,
            key,
            resource,
        }),
        _ => Err(syn::Error::new_spanned(
            &input.ident,
            "SqlRow needs `#[sql(table = \"...\", key = \"...\")]`",
        )),
    }
}

fn read_only(field: &syn::Field) -> syn::Result<bool> {
    let mut found = false;
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("sql")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("read_only") {
                found = true;
                Ok(())
            } else {
                Err(meta.error("expected `read_only`"))
            }
        })?;
    }
    Ok(found)
}

pub fn expand(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let TableAttr {
        name,
        key,
        resource,
    } = table(input)?;
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "SqlRow needs a struct",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "SqlRow needs named fields",
        ));
    };
    let mut columns = Vec::new();
    let mut written = Vec::new();
    let mut reads = Vec::new();
    let mut key_field = None;
    for field in &fields.named {
        let ident = field
            .ident
            .as_ref()
            .ok_or_else(|| syn::Error::new_spanned(field, "SqlRow needs named fields"))?;
        let column = ident.to_string();
        if column == key.value() {
            key_field = Some(ident.clone());
        }
        reads.push((ident.clone(), Some(column.clone())));
        if !read_only(field)? {
            written.push(ident.clone());
        }
        columns.push(column);
    }
    let key_field = key_field
        .ok_or_else(|| syn::Error::new_spanned(&key, "the key names no field of the struct"))?;
    let ident = &input.ident;
    let store = resource.then(|| {
        quote! {
            impl ::contract::resource::ResourceStore<Self> for #ident {
                fn all(
                    _ctx: &::contract::ToolCtx,
                ) -> ::utils::BoxFuture<'_, ::anyhow::Result<::contract::resource::Listed<Self>>> {
                    ::std::boxed::Box::pin(async {
                        ::std::result::Result::Ok((
                            ::db::table::Table::<Self>::all()?,
                            ::std::vec::Vec::new(),
                        ))
                    })
                }

                fn page<Q: ::contract::resource::Resource<Item = Self>>(
                    query: ::contract::resource::Query<Q>,
                    _ctx: &::contract::ToolCtx,
                ) -> ::utils::BoxFuture<'_, ::anyhow::Result<::contract::paging::Page<Self>>> {
                    ::std::boxed::Box::pin(async move { ::db::table::Table::<Self>::list::<Q>(&query) })
                }
            }
        }
    });
    let row = TableRowParts {
        vis: input.vis.clone(),
        table: name.value(),
        conflict: Vec::new(),
        keys: vec![key_field],
        columns,
        reads,
        written,
    };
    let row = table_row(&quote!(::db), ident, &row);
    Ok(quote! {
        #store
        #row
    })
}

pub(crate) struct TableRowParts {
    pub vis: syn::Visibility,
    pub table: String,
    pub conflict: Vec<String>,
    pub keys: Vec<syn::Ident>,
    pub columns: Vec<String>,
    pub reads: Vec<(syn::Ident, Option<String>)>,
    pub written: Vec<syn::Ident>,
}

fn variant(column: &str) -> syn::Ident {
    let mut out = String::with_capacity(column.len());
    for part in column.split('_') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase().chain(chars));
        }
    }
    quote::format_ident!("{out}")
}

pub(crate) fn table_row(
    db: &TokenStream2,
    ident: &syn::Ident,
    row: &TableRowParts,
) -> TokenStream2 {
    let TableRowParts {
        vis,
        table,
        conflict,
        keys,
        columns,
        reads,
        written,
    } = row;
    let written_names: Vec<String> = written.iter().map(ToString::to_string).collect();
    let key_names: Vec<String> = keys.iter().map(ToString::to_string).collect();
    let by_name = reads.iter().map(|(field, column)| {
        column.as_ref().map_or_else(
            || quote!(#field: ::core::default::Default::default()),
            |column| quote!(#field: row.get(#column)?),
        )
    });
    let mut position = 0_usize;
    let mut by_position = Vec::with_capacity(reads.len());
    for (field, column) in reads {
        by_position.push(column.as_ref().map_or_else(
            || quote!(#field: ::core::default::Default::default()),
            |_| {
                let at = position;
                position += 1;
                quote!(#field: row.get(offset + #at)?)
            },
        ));
    }
    let column_ident = quote::format_ident!("{ident}Column");
    let variants: Vec<syn::Ident> = columns.iter().map(|c| variant(c)).collect();
    quote! {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #vis enum #column_ident {
            #(#variants),*
        }

        impl #db::table::ColumnName for #column_ident {
            fn name(self) -> &'static str {
                match self {
                    #(Self::#variants => #columns),*
                }
            }
        }

        impl #db::table::Columns for #ident {
            type Column = #column_ident;
        }

        impl #db::table::TableRow for #ident {
            const TABLE: &'static str = #table;
            const KEY: &'static [&'static str] = &[#(#key_names),*];
            const COLUMNS: &'static [&'static str] = &[#(#columns),*];
            const WRITTEN: &'static [&'static str] = &[#(#written_names),*];
            const CONFLICT: &'static [&'static str] = &[#(#conflict),*];

            fn key(&self) -> #db::table::sqlite::Result<::std::vec::Vec<#db::table::SqlValue>> {
                ::std::result::Result::Ok(::std::vec![#(#db::table::value(&self.#keys)?),*])
            }

            fn written(&self) -> #db::table::sqlite::Result<::std::vec::Vec<#db::table::SqlValue>> {
                ::std::result::Result::Ok(::std::vec![#(#db::table::value(&self.#written)?),*])
            }

            fn read(row: &#db::table::SqlRow<'_>) -> #db::table::sqlite::Result<Self> {
                ::std::result::Result::Ok(Self { #(#by_name),* })
            }

            fn read_at(row: &#db::table::SqlRow<'_>, offset: usize) -> #db::table::sqlite::Result<Self> {
                ::std::result::Result::Ok(Self { #(#by_position),* })
            }
        }
    }
}
