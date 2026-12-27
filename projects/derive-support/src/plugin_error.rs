use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{
    Attribute, Data, DeriveInput, Expr, ExprLit, Fields, Lit, Meta, Token, Type,
    punctuated::Punctuated,
};

#[must_use]
pub fn expand(item: DeriveInput) -> TokenStream2 {
    let plugin_attr_shim = deprecated_plugin_attr_span(&item).map(|span| {
        crate::deprecation_shim(
            span,
            "the `#[plugin(...)]` variant attribute is deprecated — rename it to `#[orca(...)]` as soon as possible as this will go away in a near-term release.",
        )
    });
    match expand_inner(item) {
        Ok(ts) => quote::quote! { #ts #plugin_attr_shim },
        Err(e) => e.to_compile_error(),
    }
}

fn is_variant_attr(a: &Attribute) -> bool {
    a.path().is_ident("orca") || a.path().is_ident("plugin")
}

fn deprecated_plugin_attr_span(item: &DeriveInput) -> Option<proc_macro2::Span> {
    use syn::spanned::Spanned;
    fn scan(attrs: &[Attribute]) -> Option<proc_macro2::Span> {
        attrs
            .iter()
            .find(|a| a.path().is_ident("plugin"))
            .map(Spanned::span)
    }
    if let Some(s) = scan(&item.attrs) {
        return Some(s);
    }
    match &item.data {
        Data::Struct(s) => s.fields.iter().find_map(|f| scan(&f.attrs)),
        Data::Enum(e) => e
            .variants
            .iter()
            .find_map(|v| scan(&v.attrs).or_else(|| v.fields.iter().find_map(|f| scan(&f.attrs)))),
        Data::Union(u) => u.fields.named.iter().find_map(|f| scan(&f.attrs)),
    }
}

struct VariantPlugin {
    display: String,
    from: bool,
}

fn take_variant_plugin(
    attrs: &mut Vec<Attribute>,
    span: &syn::Ident,
) -> syn::Result<VariantPlugin> {
    let mut display: Option<String> = None;
    let mut from = false;
    for attr in attrs.iter() {
        if !is_variant_attr(attr) {
            continue;
        }
        let metas = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?;
        for m in &metas {
            match m {
                Meta::NameValue(nv) if nv.path.is_ident("display") => {
                    if let Expr::Lit(ExprLit {
                        lit: Lit::Str(s), ..
                    }) = &nv.value
                    {
                        display = Some(s.value());
                    } else {
                        return Err(syn::Error::new_spanned(
                            &nv.value,
                            "#[plugin(display = ...)] expects a string literal",
                        ));
                    }
                }
                Meta::Path(p) if p.is_ident("from") => from = true,
                other @ (Meta::Path(_) | Meta::List(_) | Meta::NameValue(_)) => {
                    return Err(syn::Error::new_spanned(
                        other,
                        "#[plugin_error] variants accept only `display = \"...\"` and `from`",
                    ));
                }
            }
        }
    }
    attrs.retain(|a| !is_variant_attr(a));
    let display = display.ok_or_else(|| {
        syn::Error::new_spanned(
            span,
            format!("variant `{span}` is missing #[plugin(display = \"...\")]"),
        )
    })?;
    Ok(VariantPlugin { display, from })
}

#[derive(Default)]
struct ErrorArms {
    display: Vec<TokenStream2>,
    from_impls: Vec<TokenStream2>,
    source: Vec<TokenStream2>,
}

struct SingleField<'a> {
    pattern: TokenStream2,
    constructor: TokenStream2,
    ty: &'a Type,
}

fn format_placeholders(display: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut chars = display.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '{' {
            continue;
        }
        if chars.peek() == Some(&'{') {
            chars.next();
            continue;
        }
        let name: String =
            std::iter::from_fn(|| chars.next_if(|n| n.is_alphanumeric() || *n == '_')).collect();
        if !name.is_empty() {
            names.push(name);
        }
    }
    names
}

fn single_field_error(vident: &syn::Ident, message: &str) -> syn::Error {
    syn::Error::new_spanned(vident, message)
}

fn named_variant<'a>(
    arms: &mut ErrorArms,
    vident: &syn::Ident,
    display: &str,
    named: &'a syn::FieldsNamed,
    from: bool,
) -> syn::Result<Option<SingleField<'a>>> {
    let binds: Vec<&syn::Ident> = named
        .named
        .iter()
        .filter_map(|f| f.ident.as_ref())
        .collect();
    let referenced = format_placeholders(display);
    let displayed: Vec<&&syn::Ident> = binds
        .iter()
        .filter(|b| referenced.contains(&b.to_string()))
        .collect();
    arms.display.push(quote! {
        Self::#vident { #( #displayed, )* .. } => ::core::write!(f, #display),
    });
    match (binds.as_slice(), named.named.first()) {
        (&[field], Some(only)) => Ok(Some(SingleField {
            pattern: quote! { Self::#vident { #field: __src, .. } },
            constructor: quote! { Self::#vident { #field: __v } },
            ty: &only.ty,
        })),
        _ if from => Err(single_field_error(
            vident,
            "#[plugin(from)] needs exactly one field",
        )),
        _ => Ok(None),
    }
}

fn expand_variant(
    arms: &mut ErrorArms,
    enum_ident: &syn::Ident,
    generics: &syn::Generics,
    variant: &mut syn::Variant,
) -> syn::Result<()> {
    let vident = variant.ident.clone();
    let cfg = take_variant_plugin(&mut variant.attrs, &vident)?;
    let display = &cfg.display;
    let single = match &variant.fields {
        Fields::Unit => {
            arms.display.push(quote! {
                Self::#vident => ::core::write!(f, #display),
            });
            if cfg.from {
                return Err(single_field_error(
                    &vident,
                    "#[plugin(from)] needs a single-field variant",
                ));
            }
            None
        }
        Fields::Named(named) => named_variant(arms, &vident, display, named, cfg.from)?,
        Fields::Unnamed(unnamed) => {
            let binds: Vec<syn::Ident> = (0..unnamed.unnamed.len())
                .map(|i| syn::Ident::new(&format!("__{i}"), vident.span()))
                .collect();
            arms.display.push(quote! {
                Self::#vident( #( #binds ),* ) => ::core::write!(f, #display, #( #binds ),* ),
            });
            match (unnamed.unnamed.len(), unnamed.unnamed.first()) {
                (1, Some(only)) => Some(SingleField {
                    pattern: quote! { Self::#vident(__src) },
                    constructor: quote! { Self::#vident(__v) },
                    ty: &only.ty,
                }),
                _ if cfg.from => {
                    return Err(single_field_error(
                        &vident,
                        "#[plugin(from)] needs a single-field variant",
                    ));
                }
                _ => None,
            }
        }
    };
    if cfg.from
        && let Some(field) = single
    {
        arms.from_impls.push(from_impl(
            enum_ident,
            generics,
            &field.constructor,
            field.ty,
        ));
        let pattern = field.pattern;
        arms.source.push(quote! {
            #pattern => ::core::option::Option::Some(__src),
        });
    }
    Ok(())
}

fn expand_inner(mut item: DeriveInput) -> syn::Result<TokenStream2> {
    let Data::Enum(data) = &mut item.data else {
        return Err(syn::Error::new_spanned(
            &item.ident,
            "#[plugin_error] can only be applied to an enum",
        ));
    };

    let mut arms = ErrorArms::default();
    let enum_ident = item.ident.clone();
    for variant in &mut data.variants {
        expand_variant(&mut arms, &enum_ident, &item.generics, variant)?;
    }
    let every_variant_has_source = arms.source.len() == data.variants.len();
    let ErrorArms {
        display: display_arms,
        from_impls,
        source: source_arms,
    } = arms;

    ensure_debug_derive(&mut item.attrs);

    let (impl_g, ty_g, where_g) = item.generics.split_for_impl();

    let fallback_arm = if every_variant_has_source {
        quote! {}
    } else {
        quote! { _ => ::core::option::Option::None, }
    };
    let source_fn = if source_arms.is_empty() {
        quote! {}
    } else {
        quote! {
            fn source(&self) -> ::core::option::Option<&(dyn ::std::error::Error + 'static)> {
                match self {
                    #( #source_arms )*
                    #fallback_arm
                }
            }
        }
    };

    let expanded = quote! {
        #item

        impl #impl_g ::core::fmt::Display for #enum_ident #ty_g #where_g {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                match self {
                    #( #display_arms )*
                }
            }
        }

        impl #impl_g ::std::error::Error for #enum_ident #ty_g #where_g {
            #source_fn
        }

        #( #from_impls )*
    };
    Ok(expanded)
}

fn from_impl(
    enum_ident: &syn::Ident,
    generics: &syn::Generics,
    constructor: &TokenStream2,
    ty: &Type,
) -> TokenStream2 {
    let (impl_g, ty_g, where_g) = generics.split_for_impl();
    quote! {
        impl #impl_g ::core::convert::From<#ty> for #enum_ident #ty_g #where_g {
            fn from(__v: #ty) -> Self {
                #constructor
            }
        }
    }
}

fn ensure_debug_derive(attrs: &mut Vec<Attribute>) {
    let has_debug = attrs.iter().any(|a| {
        a.path().is_ident("derive")
            && a.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .is_ok_and(|metas| metas.iter().any(|m| m.path().is_ident("Debug")))
    });
    if !has_debug {
        attrs.push(syn::parse_quote! { #[derive(Debug)] });
    }
}
