use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::punctuated::Punctuated;
use syn::{Attribute, Expr, ExprLit, Lit, MetaList, MetaNameValue, Token, parse_quote};

pub(crate) fn extension(contract: &TokenStream2, list: &MetaList) -> syn::Result<Attribute> {
    let hints = list.parse_args_with(Punctuated::<MetaNameValue, Token![,]>::parse_terminated)?;
    let sets = |key: &str| hints.iter().any(|hint| hint.path.is_ident(key));
    if sets("order") && !sets("group") {
        return Err(syn::Error::new_spanned(
            list,
            "`order` places a view within its group; add `group = ...`",
        ));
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
        let attr = extension(&quote!(::contract), &list).unwrap();
        let attr = attr.to_token_stream().to_string().replace(' ', "");
        assert!(attr.contains("\"x-orca-view\"=::contract::view::ViewHints"));
        assert!(attr.contains("group:Some(::contract::view::NavGroupKey::Storage)"));
        assert!(attr.contains("order:Some(2)"));
        assert!(attr.contains("label:Some(\"Gadget\".to_owned())"));
    }

    #[test]
    fn an_order_without_a_group_is_refused() {
        let list: MetaList = parse_quote!(view(order = 2));
        assert!(extension(&quote!(::contract), &list).is_err());
    }
}
