use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{Expr, Ident, ItemFn, LitStr, Token, Type, parse2};

#[must_use]
pub fn emit_inventory_submit(inventory: &TokenStream2, entry: &TokenStream2) -> TokenStream2 {
    quote!(#inventory::submit! { #entry })
}

struct RouteAttr {
    method: Ident,
    path: LitStr,
    auth: Expr,
    mount: Ident,
    state: Option<Type>,
    layer: Option<Expr>,
    krate: syn::Path,
}

impl Parse for RouteAttr {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let method: Ident = input.parse()?;
        input.parse::<Token![,]>()?;
        let path: LitStr = input.parse()?;
        let mut auth = None;
        let mut mount = format_ident!("Api");
        let mut state = None;
        let mut layer = None;
        let mut krate: syn::Path = syn::parse_quote!(::dispatch);
        while !input.is_empty() {
            input.parse::<Token![,]>()?;
            if input.peek(Token![crate]) {
                input.parse::<Token![crate]>()?;
                input.parse::<Token![=]>()?;
                krate = input.parse()?;
                continue;
            }
            let key: Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            match key.to_string().as_str() {
                "auth" => auth = Some(input.parse()?),
                "mount" => mount = input.parse()?,
                "state" => state = Some(input.parse()?),
                "layer" => layer = Some(input.parse()?),
                other => {
                    return Err(syn::Error::new_spanned(
                        &key,
                        format!("unknown #[orca_route] key `{other}`"),
                    ));
                }
            }
        }
        let auth = auth.ok_or_else(|| {
            syn::Error::new(
                path.span(),
                "#[orca_route] needs `auth = Public | Session | Role(..)`",
            )
        })?;
        Ok(Self {
            method,
            path,
            auth,
            mount,
            state,
            layer,
            krate,
        })
    }
}

fn method_of(method: &Ident) -> syn::Result<(Ident, Ident)> {
    let (variant, routing) = match method.to_string().as_str() {
        "GET" => ("Get", "get"),
        "POST" => ("Post", "post"),
        "PATCH" => ("Patch", "patch"),
        "DELETE" => ("Delete", "delete"),
        "ANY" => ("Any", "any"),
        other => {
            return Err(syn::Error::new_spanned(
                method,
                format!("#[orca_route] method `{other}` is not GET, POST, PATCH, DELETE or ANY"),
            ));
        }
    };
    Ok((format_ident!("{variant}"), format_ident!("{routing}")))
}

fn auth_of(auth: &Expr, krate: &syn::Path) -> syn::Result<TokenStream2> {
    match auth {
        Expr::Path(level) => Ok(quote!(#krate::routes::RouteAuth::#level)),
        Expr::Call(call) => {
            let func = &call.func;
            let role = call.args.first().ok_or_else(|| {
                syn::Error::new_spanned(call, "#[orca_route] `Role(..)` needs a role")
            })?;
            Ok(quote!(#krate::routes::RouteAuth::#func(#krate::routes::RoleName::#role)))
        }
        other => Err(syn::Error::new_spanned(
            other,
            "#[orca_route] auth is `Public`, `Session` or `Role(..)`",
        )),
    }
}

#[must_use]
pub fn expand(attr: TokenStream2, item: TokenStream2) -> TokenStream2 {
    expand_route(attr, item).unwrap_or_else(syn::Error::into_compile_error)
}

fn expand_route(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let attr: RouteAttr = parse2(attr)?;
    let handler: ItemFn = parse2(item)?;
    let RouteAttr {
        method,
        path,
        auth,
        mount,
        state,
        layer,
        krate,
    } = &attr;
    let (variant, routing) = method_of(method)?;
    let auth = auth_of(auth, krate)?;
    let name = &handler.sig.ident;
    let route_key: String = path
        .value()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let builder = format_ident!("__orca_route_{name}{route_key}");
    let with_state = state
        .as_ref()
        .map(|ty| quote!(.with_state(states.get::<#ty>()?)));
    let with_layer = layer.as_ref().map(|layer| quote!(.layer(#layer)));
    let entry = quote! {
        #krate::routes::RouteEntry {
            path: #path,
            method: #krate::routes::HttpMethod::#variant,
            auth: #auth,
            mount: #krate::routes::RouteMount::#mount,
            name: stringify!(#name),
            handler: #builder,
        }
    };
    let submit = emit_inventory_submit(&quote!(#krate::routes::inventory), &entry);
    Ok(quote! {
        #handler

        fn #builder(
            states: &#krate::routes::RouteStates,
        ) -> #krate::routes::RouteResult {
            let _ = states;
            Ok(#krate::routes::axum::routing::#routing(#name) #with_state #with_layer)
        }

        #submit
    })
}
