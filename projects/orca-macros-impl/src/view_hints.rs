use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::punctuated::Punctuated;
use syn::{
    Attribute, DeriveInput, Expr, ExprLit, Lit, LitStr, Meta, MetaList, MetaNameValue, Token,
    parse_quote,
};

use crate::plugin_struct::{OrcaStructFlag, PluginStructAttr, named_fields_mut};

fn renamed(field: &syn::Field) -> syn::Result<Option<String>> {
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("serde")) {
        for meta in attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)? {
            if let Meta::NameValue(nv) = meta
                && nv.path.is_ident("rename")
            {
                return crate::lit_str(&nv.value).map(|name| Some(name.value()));
            }
        }
    }
    Ok(None)
}

pub(crate) fn wire_names(
    attr: &PluginStructAttr,
    item: &mut DeriveInput,
) -> syn::Result<Vec<String>> {
    let case = attr.rename_all.as_ref().map(LitStr::value);
    let camel = case.as_deref() == Some("camelCase")
        || (case.is_none() && !attr.has(OrcaStructFlag::Verbatim));
    named_fields_mut(item)
        .filter_map(|field| {
            let ident = field.ident.as_ref()?.to_string();
            Some(renamed(field).map(|name| {
                name.unwrap_or_else(|| {
                    if camel {
                        crate::snake_aliases::camel_name(&ident)
                    } else {
                        ident
                    }
                })
            }))
        })
        .collect()
}

fn check_field(value: &Expr, wire_names: &[String]) -> syn::Result<()> {
    if let Expr::Array(fields) = value {
        return fields
            .elems
            .iter()
            .try_for_each(|field| check_field(field, wire_names));
    }
    let name = crate::lit_str(value)?.value();
    let field = name.split('.').next().unwrap_or(&name);
    if wire_names.iter().any(|known| known == field) {
        return Ok(());
    }
    Err(syn::Error::new_spanned(
        value,
        format!(
            "no field `{field}`; expected one of {}",
            wire_names.join(", ")
        ),
    ))
}

pub(crate) fn extension(
    contract: &TokenStream2,
    list: &MetaList,
    wire_names: &[String],
) -> syn::Result<Attribute> {
    let hints = list.parse_args_with(Punctuated::<MetaNameValue, Token![,]>::parse_terminated)?;
    let sets = |key: &str| hints.iter().any(|hint| hint.path.is_ident(key));
    if sets("order") && !sets("group") {
        return Err(syn::Error::new_spanned(
            list,
            "`order` places a view within its group; add `group = ...`",
        ));
    }
    for hint in &hints {
        if ["primary", "status", "columns"]
            .iter()
            .any(|key| hint.path.is_ident(key))
        {
            check_field(&hint.value, wire_names)?;
        }
    }
    let hints = hints.iter().map(|hint| {
        let key = &hint.path;
        let value = &hint.value;
        if key.is_ident("group") {
            quote!(#key: Some(#contract::view::NavGroupKey::#value))
        } else if let Expr::Lit(ExprLit {
            lit: Lit::Str(text),
            ..
        }) = value
        {
            quote!(#key: Some(#text.to_owned()))
        } else if let Expr::Array(fields) = value {
            let fields = fields.elems.iter();
            quote!(#key: Some(::std::vec![#(#fields.to_owned()),*]))
        } else {
            quote!(#key: Some(#value))
        }
    });
    Ok(parse_quote! {
        #[schemars(extend("x-orca-view" = #contract::view::ViewHints {
            #(#hints,)*
            ..::core::default::Default::default()
        }))]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::ToTokens;

    #[test]
    fn hints_become_a_typed_schema_extension() {
        let list: MetaList = parse_quote!(view(group = Storage, order = 2, label = "Gadget"));
        let attr = extension(&quote!(::contract), &list, &[]).unwrap();
        let attr = attr.to_token_stream().to_string().replace(' ', "");
        assert!(attr.contains("\"x-orca-view\"=::contract::view::ViewHints"));
        assert!(attr.contains("group:Some(::contract::view::NavGroupKey::Storage)"));
        assert!(attr.contains("order:Some(2)"));
        assert!(attr.contains("label:Some(\"Gadget\".to_owned())"));
    }

    #[test]
    fn an_order_without_a_group_is_refused() {
        let list: MetaList = parse_quote!(view(order = 2));
        assert!(extension(&quote!(::contract), &list, &[]).is_err());
    }

    #[test]
    fn a_primary_or_status_must_name_a_field_as_the_wire_spells_it() {
        let accepts = |attr: &PluginStructAttr, list: MetaList| {
            let mut item: DeriveInput = parse_quote! {
                struct Gadget {
                    share_name: String,
                    #[serde(rename = "level")]
                    severity: String,
                    health: Health,
                }
            };
            let names = wire_names(attr, &mut item).unwrap();
            extension(&quote!(::contract), &list, &names).is_ok()
        };
        let camel = PluginStructAttr::default();
        let verbatim: PluginStructAttr = parse_quote!(verbatim);
        assert!(accepts(
            &camel,
            parse_quote!(view(columns = ["shareName", "health.state"]))
        ));
        assert!(!accepts(
            &camel,
            parse_quote!(view(columns = ["shareName", "host"]))
        ));
        assert!(accepts(&camel, parse_quote!(view(primary = "shareName"))));
        assert!(accepts(&camel, parse_quote!(view(status = "level"))));
        assert!(accepts(&camel, parse_quote!(view(status = "health.state"))));
        assert!(accepts(
            &verbatim,
            parse_quote!(view(primary = "share_name"))
        ));
        assert!(!accepts(&camel, parse_quote!(view(primary = "share_name"))));
        assert!(!accepts(&camel, parse_quote!(view(status = "severity"))));
        assert!(!accepts(&camel, parse_quote!(view(primary = "sharename"))));
    }
}
