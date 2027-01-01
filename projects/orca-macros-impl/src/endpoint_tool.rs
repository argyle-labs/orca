use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, format_ident, quote};
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{FnArg, ItemFn, Meta, Path, Token, parse_quote, parse2};

pub fn expand(attr: TokenStream2, item: TokenStream2) -> TokenStream2 {
    let func: ItemFn = match parse2(item) {
        Ok(f) => f,
        Err(e) => return e.to_compile_error(),
    };
    let metas = match Punctuated::<Meta, Token![,]>::parse_terminated.parse2(attr) {
        Ok(m) => m,
        Err(e) => return e.to_compile_error(),
    };

    let mut resolve: Path = parse_quote!(make_client);
    let macros = crate::macros_path();
    let mut tool_metas: Vec<Meta> = Vec::new();
    for m in metas {
        if let Meta::NameValue(nv) = &m
            && nv.path.is_ident("endpoint")
        {
            match parse2::<Path>(nv.value.to_token_stream()) {
                Ok(p) => resolve = p,
                Err(e) => return e.to_compile_error(),
            }
            continue;
        }
        tool_metas.push(m);
    }

    if let Some(doc) = func.attrs.iter().find(|a| crate::is_doc_comment(a)) {
        return syn::Error::new_spanned(
            doc,
            "doc comments are not descriptions; use `#[orca::tool(endpoint = ..., description = \"...\")]`",
        )
        .to_compile_error();
    }

    let mut inputs = func.sig.inputs.iter();
    let Some(FnArg::Typed(client_arg)) = inputs.next() else {
        return syn::Error::new_spanned(
            &func.sig,
            "#[orca::tool(endpoint = ...)] fn must take the resolved client as its first parameter",
        )
        .to_compile_error();
    };
    let client_pat = &client_arg.pat;

    let mut fields = Vec::new();
    let mut binds = Vec::new();
    for arg in inputs {
        let FnArg::Typed(pt) = arg else {
            return syn::Error::new_spanned(
                arg,
                "#[orca::tool(endpoint = ...)] does not take a receiver",
            )
            .to_compile_error();
        };
        let attrs = &pt.attrs;
        let pat = &pt.pat;
        let ty = &pt.ty;
        fields.push(quote! { #(#attrs)* pub #pat: #ty });
        binds.push(quote! { let #pat = args.#pat; });
    }

    let fn_name = &func.sig.ident;
    let struct_name = format_ident!("{}Args", to_pascal(&fn_name.to_string()));
    let ret = &func.sig.output;
    let body = &func.block;
    quote! {
        #[#macros::object(args)]
        pub struct #struct_name {
            #[arg(long)]
            #[orca(description = "Registered endpoint name.")]
            pub endpoint: String,
            #(#fields,)*
        }

        #[#macros::tool(#(#tool_metas),*)]
        async fn #fn_name(args: #struct_name, _ctx: &ToolCtx) #ret {
            let #client_pat = #resolve(&args.endpoint)?;
            #(#binds)*
            #body
        }
    }
}

fn to_pascal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut cap = true;
    for c in s.chars() {
        if c == '_' {
            cap = true;
        } else if cap {
            out.extend(c.to_uppercase());
            cap = false;
        } else {
            out.push(c);
        }
    }
    out
}
