use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::token::Comma;
use syn::{
    Attribute, Expr, FnArg, Ident, ItemTrait, LitStr, Meta, Pat, PatIdent, TraitItem, TraitItemFn,
    parse2,
};

struct SeamAttr {
    domain: Expr,
    register: Expr,
    deregister: Expr,
    scope: Option<Expr>,
    software: bool,
}

enum MethodMode {
    Name,
    Proxied(Option<Expr>),
    Bespoke,
    Inherited,
}

#[must_use]
pub fn expand(attr: TokenStream2, item: TokenStream2) -> TokenStream2 {
    expand_seam(attr, item).unwrap_or_else(|e| e.to_compile_error())
}

fn expand_seam(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let attr = parse_seam_attr(attr)?;
    let mut seam: ItemTrait = parse2(item)?;
    let methods = seam
        .items
        .iter_mut()
        .filter_map(|item| {
            if let TraitItem::Fn(f) = item {
                Some(f)
            } else {
                None
            }
        })
        .map(|f| {
            let mode = take_mode(f)?;
            proxy_method(&attr.domain, f, mode)
        })
        .collect::<syn::Result<Vec<_>>>()?;
    let seam_ident = &seam.ident;
    let proxy = format_ident!("{}Proxy", seam_ident);
    let async_attrs: Vec<&Attribute> = seam
        .attrs
        .iter()
        .filter(|a| {
            a.path()
                .segments
                .last()
                .is_some_and(|s| s.ident == "async_trait")
        })
        .collect();
    let SeamAttr {
        domain,
        register,
        deregister,
        scope,
        software,
    } = &attr;
    let (software_param, software_arg, domain_entry) = if *software {
        (
            quote!(software: &str,),
            quote!(software,),
            quote!(crate::seam::SeamDomain::bound(
                #domain,
                |binding: crate::seam::SeamBinding<'_>| {
                    register_from_def(binding.software, binding.def.name.clone(), binding.invoke)
                },
                #deregister,
            )),
        )
    } else {
        (
            quote!(),
            quote!(),
            quote!(crate::seam::SeamDomain::by_name(#domain, register_from_def, #deregister)),
        )
    };
    let scoped = scope
        .as_ref()
        .map(|s| quote!(.scoped(crate::seam::NameScope::#s)));
    Ok(quote! {
        #seam

        #[cfg(feature = "in-process")]
        struct #proxy {
            name: String,
            invoke: crate::seam::InvokeThunk,
        }

        #[cfg(feature = "in-process")]
        #(#async_attrs)*
        impl #seam_ident for #proxy {
            #(#methods)*
        }

        #[cfg(feature = "in-process")]
        pub fn register_from_def(
            #software_param
            name: String,
            invoke: crate::seam::InvokeThunk,
        ) -> anyhow::Result<()> {
            crate::seam::RegisterOutcome::into_result(#register(
                #software_arg
                std::sync::Arc::new(#proxy { name, invoke }),
            ))
        }

        #[cfg(feature = "in-process")]
        crate::seam::inventory::submit! {
            #domain_entry #scoped
        }
    })
}

fn parse_seam_attr(attr: TokenStream2) -> syn::Result<SeamAttr> {
    let metas = Punctuated::<Meta, Comma>::parse_terminated.parse2(attr)?;
    let (mut domain, mut register, mut deregister, mut scope) = (None, None, None, None);
    let mut software = false;
    for meta in metas {
        match meta {
            Meta::Path(p) if p.is_ident("software") => software = true,
            Meta::NameValue(nv) if nv.path.is_ident("domain") => domain = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("register") => register = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("deregister") => deregister = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("scope") => scope = Some(nv.value),
            other @ (Meta::Path(_) | Meta::List(_) | Meta::NameValue(_)) => {
                return Err(syn::Error::new_spanned(
                    other,
                    "#[orca_seam] takes domain, register, deregister, scope and software",
                ));
            }
        }
    }
    let required = |value: Option<Expr>, key: &str| {
        value.ok_or_else(|| {
            syn::Error::new(
                Span::call_site(),
                format!("#[orca_seam] needs `{key} = ...`"),
            )
        })
    };
    Ok(SeamAttr {
        domain: required(domain, "domain")?,
        register: required(register, "register")?,
        deregister: required(deregister, "deregister")?,
        scope,
        software,
    })
}

fn take_mode(f: &mut TraitItemFn) -> syn::Result<MethodMode> {
    let (marks, rest): (Vec<Attribute>, Vec<Attribute>) = std::mem::take(&mut f.attrs)
        .into_iter()
        .partition(|a| a.path().is_ident("orca_seam"));
    f.attrs = rest;
    let mut mode = None;
    for mark in marks {
        let metas = mark.parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)?;
        for meta in metas {
            mode = Some(match meta {
                Meta::Path(p) if p.is_ident("skip") => MethodMode::Bespoke,
                Meta::NameValue(nv) if nv.path.is_ident("op") => {
                    MethodMode::Proxied(Some(nv.value))
                }
                other @ (Meta::Path(_) | Meta::List(_) | Meta::NameValue(_)) => {
                    return Err(syn::Error::new_spanned(
                        other,
                        "a seam method takes #[orca_seam(skip)] or #[orca_seam(op = ...)]",
                    ));
                }
            });
        }
    }
    Ok(mode.unwrap_or(if f.sig.ident == "name" {
        MethodMode::Name
    } else if f.default.is_some() {
        MethodMode::Inherited
    } else {
        MethodMode::Proxied(None)
    }))
}

fn proxy_method(
    domain: &Expr,
    f: &TraitItemFn,
    mode: MethodMode,
) -> syn::Result<Option<TokenStream2>> {
    let mut sig = f.sig.clone();
    let args: Vec<Ident> = sig
        .inputs
        .iter_mut()
        .filter_map(|input| {
            if let FnArg::Typed(typed) = input {
                Some(typed)
            } else {
                None
            }
        })
        .enumerate()
        .map(|(i, typed)| {
            let ident = format_ident!("arg{i}");
            *typed.pat = Box::new(Pat::Ident(PatIdent {
                attrs: Vec::new(),
                by_ref: None,
                mutability: None,
                ident: ident.clone(),
                subpat: None,
            }));
            ident
        })
        .collect();
    let awaited = |call: TokenStream2| {
        if sig.asyncness.is_some() {
            quote!({ #call.await })
        } else {
            quote!({ #call })
        }
    };
    let body = match mode {
        MethodMode::Inherited => return Ok(None),
        MethodMode::Name => quote!({ &self.name }),
        MethodMode::Bespoke => {
            let bespoke = format_ident!("bespoke_{}", sig.ident);
            awaited(quote!(self.#bespoke(#(#args),*)))
        }
        MethodMode::Proxied(op) => {
            let op = op.unwrap_or_else(|| {
                let lit = LitStr::new(&sig.ident.to_string(), Span::call_site());
                syn::parse_quote!(#lit)
            });
            let encoded = match args.as_slice() {
                [] => quote!(Ok(serde_json::json!({}))),
                [one] => quote!(serde_json::to_value(&#one)),
                _ => {
                    return Err(syn::Error::new_spanned(
                        &f.sig,
                        "a proxied seam method takes at most one argument; mark it #[orca_seam(skip)]",
                    ));
                }
            };
            awaited(quote!(crate::backend_thunk::call_backend(
                &self.invoke,
                #domain,
                &self.name,
                #op,
                #encoded,
            )))
        }
    };
    Ok(Some(quote!(#sig #body)))
}
