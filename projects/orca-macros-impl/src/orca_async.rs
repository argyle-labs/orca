use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::punctuated::Punctuated;
use syn::token::Comma;
use syn::{
    FnArg, GenericParam, Item, Lifetime, LifetimeParam, ReturnType, Signature, Type, WhereClause,
    parse_quote, parse2,
};

#[must_use]
pub fn expand(item: TokenStream2) -> TokenStream2 {
    match parse2::<Item>(item) {
        Ok(Item::Trait(mut it)) => {
            for m in &mut it.items {
                if let syn::TraitItem::Fn(f) = m
                    && rewrite_async_sig(&mut f.sig)
                    && let Some(block) = f.default.take()
                {
                    f.default = Some(parse_quote!({ Box::pin(async move #block) }));
                }
            }
            quote!(#it)
        }
        Ok(Item::Impl(mut it)) => {
            for m in &mut it.items {
                if let syn::ImplItem::Fn(f) = m
                    && rewrite_async_sig(&mut f.sig)
                {
                    let block = &f.block;
                    f.block = parse_quote!({ Box::pin(async move #block) });
                }
            }
            quote!(#it)
        }
        Ok(other) => syn::Error::new_spanned(
            other,
            "#[orca::seam] expects a trait definition or an impl block",
        )
        .to_compile_error(),
        Err(e) => e.to_compile_error(),
    }
}

fn rewrite_async_sig(sig: &mut Signature) -> bool {
    if sig.asyncness.take().is_none() {
        return false;
    }
    let at = Lifetime::new("'async_trait", Span::call_site());
    let mut fresh: Vec<Lifetime> = Vec::new();
    let mut counter = 0usize;

    for arg in &mut sig.inputs {
        match arg {
            FnArg::Receiver(r) => {
                if let Some((_amp, lt)) = &mut r.reference {
                    assign_receiver_lifetime(lt, &mut counter, &mut fresh);
                }
            }
            FnArg::Typed(pt) => assign_ref_lifetimes(&mut pt.ty, &mut counter, &mut fresh, false),
        }
    }

    let output: Type = match &sig.output {
        ReturnType::Default => parse_quote!(()),
        ReturnType::Type(_, t) => (**t).clone(),
    };

    let mut params: Punctuated<GenericParam, Comma> = Punctuated::new();
    for l in &fresh {
        params.push(GenericParam::Lifetime(LifetimeParam::new(l.clone())));
    }
    params.push(GenericParam::Lifetime(LifetimeParam::new(at.clone())));
    params.extend(sig.generics.params.iter().cloned());
    sig.generics.params = params;

    let where_clause = sig
        .generics
        .where_clause
        .get_or_insert_with(|| WhereClause {
            where_token: syn::token::Where::default(),
            predicates: Punctuated::new(),
        });
    for l in &fresh {
        where_clause.predicates.push(parse_quote!(#l: #at));
    }
    where_clause.predicates.push(parse_quote!(Self: #at));

    sig.output = parse_quote!(
        -> ::core::pin::Pin<Box<dyn ::core::future::Future<Output = #output> + ::core::marker::Send + #at>>
    );
    true
}

fn assign_ref_lifetimes(
    ty: &mut Type,
    counter: &mut usize,
    out: &mut Vec<Lifetime>,
    in_generic: bool,
) {
    if let Type::Path(tp) = ty {
        let generic_types = tp
            .path
            .segments
            .iter_mut()
            .filter_map(|seg| match &mut seg.arguments {
                syn::PathArguments::AngleBracketed(ab) => Some(ab.args.iter_mut()),
                syn::PathArguments::None | syn::PathArguments::Parenthesized(_) => None,
            })
            .flatten();
        for arg in generic_types {
            if let syn::GenericArgument::Type(t) = arg {
                assign_ref_lifetimes(t, counter, out, true);
            }
        }
        return;
    }
    if let Type::Reference(r) = ty {
        match &r.lifetime {
            Some(_) if in_generic => {}
            Some(existing) => out.push(existing.clone()),
            None => {
                let l = new_lt(*counter);
                r.lifetime = Some(l.clone());
                out.push(l);
                *counter += 1;
            }
        }
        assign_ref_lifetimes(&mut r.elem, counter, out, in_generic);
    }
}

fn assign_receiver_lifetime(
    lt: &mut Option<Lifetime>,
    counter: &mut usize,
    fresh: &mut Vec<Lifetime>,
) {
    if let Some(existing) = lt {
        fresh.push(existing.clone());
    } else {
        let l = new_lt(*counter);
        *lt = Some(l.clone());
        fresh.push(l);
        *counter += 1;
    }
}

fn new_lt(n: usize) -> Lifetime {
    Lifetime::new(&format!("'life{n}"), Span::call_site())
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    #[test]
    fn orca_async_rewrites_trait_required_and_provided_methods() {
        let out = expand(quote! {
            pub trait Backend: Send + Sync {
                fn name(&self) -> &str;
                async fn emit(&self, event: &Event) -> Result<Msg, Err>;
                async fn ping(&self) -> bool { true }
            }
        })
        .to_string();
        assert!(out.contains("fn name"));
        assert!(!out.contains("async fn"));
        assert!(out.contains("Pin") && out.contains("dyn") && out.contains("Future"));
        assert!(out.contains("Send"));
        assert!(out.contains("'async_trait"));
        assert!(out.contains("Self : 'async_trait") || out.contains("Self: 'async_trait"));
        assert!(out.contains("Box :: pin") || out.contains("Box::pin"));
    }

    #[test]
    fn orca_async_wraps_impl_bodies_and_leaves_sync_alone() {
        let out = expand(quote! {
            impl Backend for NtfyBackend {
                fn name(&self) -> &str { &self.name }
                async fn emit(&self, event: &Event) -> Result<Msg, Err> { send(event).await }
            }
        })
        .to_string();
        assert!(!out.contains("async fn"));
        assert!(out.contains("Box :: pin") || out.contains("Box::pin"));
        assert!(out.contains("& self . name"));
    }

    #[test]
    fn orca_async_threads_elided_refs_in_generic_args_only() {
        let out = expand(quote! {
            impl<'a> Backend for B<'a> {
                async fn rm(&self, src: Option<&str>, named: Option<&'a str>) -> bool { true }
            }
        })
        .to_string();
        assert!(out.contains("Option < & 'life1 str >"));
        assert!(out.contains("Option < & 'a str >"));
        assert!(!out.contains("'a : 'async_trait"), "{out}");
        assert!(
            out.contains("fn rm < 'life0 , 'life1 , 'async_trait >"),
            "{out}"
        );
    }

    #[test]
    fn orca_async_rejects_non_trait_non_impl() {
        let out = expand(quote! {
            struct S;
        })
        .to_string();
        assert!(out.contains("compile_error"));
    }
}
