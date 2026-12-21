#[cfg(not(test))]
use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
#[cfg(not(test))]
use syn::parse_macro_input;
use syn::{
    Expr, ExprLit, FnArg, Ident, ItemFn, Lit, LitStr, MetaNameValue, Pat, PatType, ReturnType,
    Token, Type,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
};

use derive_support::{is_canonical_uuidv7, is_doc_comment, lit_str, parse_path};

mod endpoint_tool;

#[cfg(not(test))]
#[proc_macro_attribute]
pub fn endpoint_tool(attr: TokenStream, item: TokenStream) -> TokenStream {
    endpoint_tool::expand(attr.into(), item.into()).into()
}

struct ToolAttr {
    domain: LitStr,
    verb: LitStr,
    cli_mode: Option<Ident>,
    remote_ok: bool,
    refresh_runtime: bool,
    data_mutation: Option<bool>,
    execute_gated: Option<bool>,
    dry_run_aware: bool,
    dry_run_neutralize: Option<syn::Path>,
    reaches: Vec<LitStr>,
    tool_calls: Vec<LitStr>,
    tool_callable: bool,
    remote_admin: bool,
    role: Option<LitStr>,
    second_factor: bool,
    id: Option<LitStr>,
    risk: Option<&'static str>,
    title: Option<LitStr>,
    description: LitStr,
    crate_path: syn::Path,
}

impl Parse for ToolAttr {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let items = Punctuated::<MetaNameValue, Token![,]>::parse_terminated(input)?;
        let mut domain = None;
        let mut verb = None;
        let mut cli_mode = None;
        let mut remote_ok = true;
        let mut refresh_runtime = false;
        let mut data_mutation: Option<bool> = None;
        let mut execute_gated: Option<bool> = None;
        let mut dry_run_aware = false;
        let mut dry_run_neutralize: Option<syn::Path> = None;
        let mut reaches: Vec<LitStr> = Vec::new();
        let mut tool_calls: Vec<LitStr> = Vec::new();
        let mut tool_callable = false;
        let mut remote_admin = false;
        let mut role: Option<LitStr> = None;
        let mut second_factor = false;
        let mut id: Option<LitStr> = None;
        let mut risk: Option<&'static str> = None;
        let mut title: Option<LitStr> = None;
        let mut description: Option<LitStr> = None;
        let mut crate_path: Option<syn::Path> = None;
        for nv in items {
            let key = nv
                .path
                .get_ident()
                .ok_or_else(|| syn::Error::new_spanned(&nv.path, "expected ident"))?
                .to_string();
            match key.as_str() {
                "domain" => {
                    let d = lit_str(&nv.value)?;
                    if d.value().trim().is_empty() {
                        return Err(syn::Error::new_spanned(
                            &d,
                            "`domain` must not be empty — every tool belongs to a \
                             domain. For a top-level CLI verb, add a \
                             `dispatch::cli::CLI_ALIASES` entry instead; an empty \
                             domain would mint a phantom top-level endpoint and \
                             OpenAPI tag.",
                        ));
                    }
                    domain = Some(d);
                }
                "verb" => verb = Some(lit_str(&nv.value)?),
                "remote_ok" => {
                    remote_ok = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "remote_ok expects a bool literal",
                            ));
                        }
                    };
                }
                "local_only" => {
                    let v = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "local_only expects a bool literal",
                            ));
                        }
                    };
                    if v {
                        remote_ok = false;
                    }
                }
                "refresh_runtime" => {
                    refresh_runtime = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "refresh_runtime expects a bool literal",
                            ));
                        }
                    };
                }
                "data_mutation" => {
                    data_mutation = Some(match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "data_mutation expects a bool literal",
                            ));
                        }
                    });
                }
                "execute_gated" => {
                    execute_gated = Some(match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "execute_gated expects a bool literal",
                            ));
                        }
                    });
                }
                "dry_run_aware" => {
                    dry_run_aware = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "dry_run_aware expects a bool literal",
                            ));
                        }
                    };
                }
                "dry_run_neutralize" => {
                    dry_run_neutralize = Some(parse_path(&nv.value)?);
                }
                "reaches" => {
                    let Expr::Array(arr) = &nv.value else {
                        return Err(syn::Error::new_spanned(
                            &nv.value,
                            "reaches expects an array of string literals",
                        ));
                    };
                    for e in &arr.elems {
                        let s = lit_str(e)?;
                        if s.value().trim().is_empty() {
                            return Err(syn::Error::new_spanned(
                                &s,
                                "reaches entries must not be empty",
                            ));
                        }
                        if reaches.iter().any(|r| r.value() == s.value()) {
                            return Err(syn::Error::new_spanned(
                                &s,
                                format!("duplicate reaches entry {:?}", s.value()),
                            ));
                        }
                        reaches.push(s);
                    }
                }
                "tool_callable" => {
                    tool_callable = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "tool_callable expects a bool literal",
                            ));
                        }
                    };
                }
                "remote_admin" => {
                    remote_admin = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "remote_admin expects a bool literal",
                            ));
                        }
                    };
                }
                "tool_calls" => {
                    let Expr::Array(arr) = &nv.value else {
                        return Err(syn::Error::new_spanned(
                            &nv.value,
                            "tool_calls expects an array of string literals",
                        ));
                    };
                    for e in &arr.elems {
                        let s = lit_str(e)?;
                        let v = s.value();
                        let stem = v.strip_suffix(".*").unwrap_or(&v);
                        if stem.trim().is_empty() || stem.contains('*') {
                            return Err(syn::Error::new_spanned(
                                &s,
                                "tool_calls entries are tool names or `prefix.*` globs",
                            ));
                        }
                        if tool_calls.iter().any(|r| r.value() == v) {
                            return Err(syn::Error::new_spanned(
                                &s,
                                format!("duplicate tool_calls entry {v:?}"),
                            ));
                        }
                        tool_calls.push(s);
                    }
                }
                "role" => {
                    let s = lit_str(&nv.value)?;
                    match s.value().as_str() {
                        "any" | "read" | "admin" | "super-admin" => {}
                        other => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                format!(
                                    "role must be \"any\", \"read\", \"admin\", or \"super-admin\", got {other:?}"
                                ),
                            ));
                        }
                    }
                    role = Some(s);
                }
                "second_factor" => {
                    second_factor = match &nv.value {
                        Expr::Lit(ExprLit {
                            lit: Lit::Bool(b), ..
                        }) => b.value,
                        _ => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                "second_factor expects a bool literal",
                            ));
                        }
                    };
                }
                "id" => {
                    let s = lit_str(&nv.value)?;
                    if !is_canonical_uuidv7(&s.value()) {
                        return Err(syn::Error::new_spanned(
                            &s,
                            format!(
                                "id must be a lowercase canonical UUIDv7, got {:?}",
                                s.value()
                            ),
                        ));
                    }
                    id = Some(s);
                }
                "risk" => {
                    let lit = lit_str(&nv.value)?;
                    risk = Some(match lit.value().as_str() {
                        "low" => "Low",
                        "medium" => "Medium",
                        "high" => "High",
                        other => {
                            return Err(syn::Error::new_spanned(
                                &nv.value,
                                format!(
                                    "risk must be \"low\", \"medium\", or \"high\", got {other:?}"
                                ),
                            ));
                        }
                    });
                }
                "title" => {
                    title = Some(lit_str(&nv.value)?);
                }
                "description" => {
                    if description.is_some() {
                        return Err(syn::Error::new_spanned(&nv.path, "duplicate `description`"));
                    }
                    let d = lit_str(&nv.value)?;
                    if d.value().trim().is_empty() {
                        return Err(syn::Error::new_spanned(
                            &nv.value,
                            "`description` must not be empty",
                        ));
                    }
                    description = Some(d);
                }
                "crate" => {
                    crate_path = Some(parse_path(&nv.value)?);
                }
                "cli" => {
                    cli_mode = Some(match &nv.value {
                        Expr::Path(p) => p
                            .path
                            .get_ident()
                            .ok_or_else(|| syn::Error::new_spanned(&nv.value, "expected ident"))?
                            .clone(),
                        Expr::Lit(ExprLit {
                            lit: Lit::Str(s), ..
                        }) => Ident::new(&s.value(), s.span()),
                        _ => return Err(syn::Error::new_spanned(&nv.value, "expected ident")),
                    });
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        &nv.path,
                        format!("unknown key: {other}"),
                    ));
                }
            }
        }
        if remote_ok && role.as_ref().is_some_and(|r| r.value() == "super-admin") {
            return Err(syn::Error::new(
                Span::call_site(),
                "role = \"super-admin\" requires local_only = true",
            ));
        }
        Ok(Self {
            domain: domain
                .ok_or_else(|| syn::Error::new(Span::call_site(), "missing `domain = \"…\"`"))?,
            verb: verb
                .ok_or_else(|| syn::Error::new(Span::call_site(), "missing `verb = \"…\"`"))?,
            cli_mode,
            remote_ok,
            refresh_runtime,
            data_mutation,
            execute_gated,
            dry_run_aware,
            dry_run_neutralize,
            reaches,
            tool_calls,
            tool_callable,
            remote_admin,
            role,
            second_factor,
            id,
            risk,
            title,
            description: description.ok_or_else(|| {
                syn::Error::new(Span::call_site(), "missing `description = \"…\"`")
            })?,
            crate_path: crate_path.unwrap_or_else(derive_support::default_crate_path),
        })
    }
}

#[cfg(not(test))]
#[proc_macro_attribute]
pub fn orca_tool(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = parse_macro_input!(attr as ToolAttr);
    let item = parse_macro_input!(item as ItemFn);
    expand_to_tokens(attr, item).into()
}

fn expand_to_tokens(attr: ToolAttr, item: ItemFn) -> TokenStream2 {
    match expand(attr, item) {
        Ok(ts) => ts,
        Err(e) => e.to_compile_error(),
    }
}

fn expand(attr: ToolAttr, item: ItemFn) -> syn::Result<TokenStream2> {
    let crate_path = &attr.crate_path;
    let call_await = item.sig.asyncness.map(|_| quote! { .await });
    if let Some(doc) = item.attrs.iter().find(|a| is_doc_comment(a)) {
        return Err(syn::Error::new_spanned(
            doc,
            "doc comments are not descriptions; use `#[orca_tool(..., description = \"...\")]`",
        ));
    }
    let fn_ident = item.sig.ident.clone();
    let fn_name_str = fn_ident.to_string();
    let zst_ident = Ident::new(&snake_to_pascal(&fn_name_str), fn_ident.span());

    let mut sig_iter = item.sig.inputs.iter();
    let (args_pat, args_ty) = match sig_iter.next() {
        Some(FnArg::Typed(PatType { pat, ty, .. })) => (pat.clone(), (**ty).clone()),
        _ => {
            return Err(syn::Error::new_spanned(
                &item.sig.inputs,
                "expected first param `args: ArgsTy`",
            ));
        }
    };
    let _ = sig_iter.next();

    let output_ty = extract_ok_ty(&item.sig.output).ok_or_else(|| {
        syn::Error::new_spanned(
            &item.sig.output,
            "expected `-> Result<OutputTy>` or `-> Result<OutputTy, _>`",
        )
    })?;

    let description = &attr.description;

    let title_tokens = if let Some(s) = attr.title.as_ref() {
        quote! { ::core::option::Option::Some(#s) }
    } else {
        quote! { ::core::option::Option::None }
    };

    let domain = attr.domain;
    let verb = attr.verb;
    let tool_name = format!("{}.{}", domain.value(), verb.value());
    let remote_ok_lit = attr.remote_ok;
    let read_shaped = verb_shape::is_read_shaped(verb.value().as_str());
    let data_mutation_lit = attr.data_mutation.unwrap_or(false);
    let execute_gated_lit = attr.execute_gated.unwrap_or(!read_shaped);
    let dry_run_aware_lit = attr.dry_run_aware;
    let reaches = &attr.reaches;
    let tool_calls = &attr.tool_calls;
    let tool_callable_lit = attr.tool_callable;
    let remote_admin_lit = attr.remote_admin;
    let second_factor_lit = attr.second_factor;
    let id_tokens = if let Some(id) = &attr.id {
        quote! { ::core::option::Option::Some(#id) }
    } else {
        quote! { ::core::option::Option::None }
    };
    let risk_variant = Ident::new(
        attr.risk
            .unwrap_or(if read_shaped { "Low" } else { "Medium" }),
        Span::call_site(),
    );
    let role_const = if let Some(s) = attr.role.as_ref() {
        quote! { const REQUIRED_ROLE: &'static str = #s; }
    } else {
        let derived = if read_shaped { "any" } else { "admin" };
        quote! { const REQUIRED_ROLE: &'static str = #derived; }
    };

    let needs_args_binding = match &*args_pat {
        Pat::Ident(p) => !p.ident.to_string().starts_with('_'),
        _ => true,
    };
    let args_param = if needs_args_binding {
        quote! { #args_pat: #args_ty }
    } else {
        quote! { _args: #args_ty }
    };
    let args_forward = if needs_args_binding {
        if let Pat::Ident(p) = &*args_pat {
            let id = &p.ident;
            quote! { #id }
        } else {
            quote! { __orca_args }
        }
    } else {
        quote! { _args }
    };

    let ctx_param_name = Ident::new("ctx", Span::call_site());
    let ctx_param = quote! { #ctx_param_name: &#crate_path::contract::ToolCtx };

    let emit_peer_dispatch = attr.remote_ok;
    if attr.refresh_runtime && !emit_peer_dispatch {
        return Err(syn::Error::new_spanned(
            &item.sig.inputs,
            "refresh_runtime=true is meaningless on a local_only tool",
        ));
    }
    let refresh_runtime_stanza = if attr.refresh_runtime {
        quote! {
            let __svc_refresh = ::std::sync::Arc::clone(&__svc);
            let __peer_refresh = __peer_id.clone();
            #crate_path::reactor::spawn_detached(async move {
                for __delay_ms in [500u64, 2000, 5000, 10_000, 20_000] {
                    #crate_path::time::sleep(
                        ::std::time::Duration::from_millis(__delay_ms)
                    ).await;
                    if __svc_refresh
                        .refresh_peer_runtime(&__peer_refresh)
                        .await
                        .is_ok()
                    {
                        return;
                    }
                }
            });
        }
    } else {
        quote! {}
    };
    let local_only_reject_stanza = if emit_peer_dispatch {
        quote! {}
    } else {
        quote! {
            if let ::core::option::Option::Some(__peer) = #ctx_param_name.peer() {
                return ::core::result::Result::Err(#crate_path::anyhow::anyhow!(
                    "tool `{}` is local_only and cannot be dispatched to peer `{}`",
                    #tool_name, __peer,
                ));
            }
        }
    };
    let forward_dry_run_stanza = if execute_gated_lit || dry_run_aware_lit {
        quote! {
            if #ctx_param_name.dry_run() {
                <#zst_ident as #crate_path::contract::OrcaToolDef>::neutralize_for_dry_run(&mut __fwd_args);
            }
        }
    } else {
        quote! {}
    };
    let forward_flag_stanza = if execute_gated_lit || dry_run_aware_lit {
        let field = if execute_gated_lit {
            quote! { if #ctx_param_name.dry_run() { #crate_path::contract::plan::DRY_RUN_FIELD } else { #crate_path::contract::plan::EXECUTE_FIELD } }
        } else {
            quote! { #crate_path::contract::plan::DRY_RUN_FIELD }
        };
        let guard = if execute_gated_lit {
            quote! {}
        } else {
            quote! { #ctx_param_name.dry_run() && }
        };
        quote! {
            let mut __args_value = __args_value;
            if #guard let ::core::option::Option::Some(__obj) = __args_value.as_object_mut()
            {
                __obj.insert(
                    ::std::string::ToString::to_string(#field),
                    #crate_path::serde_json::Value::Bool(true),
                );
            }
        }
    } else {
        quote! {}
    };
    let neutralize_fn = attr.dry_run_neutralize.as_ref().map_or_else(
        || quote! {},
        |path| {
            quote! {
                const DRY_RUN_NEUTRALIZES: bool = true;
                fn neutralize_for_dry_run(args: &mut Self::Args) {
                    #path(args)
                }
            }
        },
    );
    let peer_dispatch_stanza = if emit_peer_dispatch {
        quote! {
            if let ::core::option::Option::Some(__peer_id) =
                #ctx_param_name.peer().map(::std::string::ToString::to_string)
            {
                let __svc = #ctx_param_name
                    .service::<::std::sync::Arc<dyn #crate_path::contract::RemoteExec>>()?;
                #[allow(unused_mut)]
                let mut __fwd_args = #args_forward;
                #forward_dry_run_stanza
                let __args_value = #crate_path::serde_json::to_value(&__fwd_args)
                    .map_err(|e| #crate_path::anyhow::anyhow!("peer_dispatch: serialize args: {e}"))?;
                #forward_flag_stanza
                let __out_value = __svc
                    .exec(
                        &__peer_id,
                        #tool_name,
                        __args_value,
                        #ctx_param_name.relay_caller(),
                        #ctx_param_name.correlation_id().map(::std::string::ToString::to_string),
                    )
                    .await?;
                let __out: #output_ty = #crate_path::serde_json::from_value(__out_value)
                    .map_err(|e| #crate_path::anyhow::anyhow!(
                        "peer_dispatch: decode {} output from peer {}: {}",
                        #tool_name, __peer_id, e,
                    ))?;
                #refresh_runtime_stanza
                return ::core::result::Result::Ok(__out);
            }
        }
    } else {
        quote! {}
    };

    let inner_fn = item;

    let cli_block = if let Some("manual" | "skip") =
        attr.cli_mode.as_ref().map(ToString::to_string).as_deref()
    {
        quote! {}
    } else {
        quote! {
            const _: () = {
                #crate_path::tool_registry::register_op! {
                    crate_path: #crate_path,
                    tool: #zst_ident,
                    domain: #domain,
                    verb: #verb,
                    summary: <#zst_ident as #crate_path::contract::OrcaToolDef>::DESCRIPTION,
                }
            };
        }
    };

    let openapi_block = quote! {
        #crate_path::inventory::submit! {
            #crate_path::tool_registry::OpenApiToolRegistration::of::<#zst_ident>(#title_tokens, #domain)
        }
    };

    let expanded = quote! {
        #inner_fn

        #[allow(non_camel_case_types)]
        pub struct #zst_ident;

        impl #crate_path::contract::OrcaToolDef for #zst_ident {
            const ID: ::core::option::Option<&'static str> = #id_tokens;
            const NAME: &'static str = #tool_name;
            const DESCRIPTION: &'static str = #description;
            const REMOTE_OK: bool = #remote_ok_lit;
            const LOCAL_ONLY: bool = !#remote_ok_lit;
            const DATA_MUTATION: bool = #data_mutation_lit;
            const EXECUTE_GATED: bool = #execute_gated_lit;
            const RISK: #crate_path::contract::Risk = #crate_path::contract::Risk::#risk_variant;
            const DRY_RUN_AWARE: bool = #dry_run_aware_lit;
            const REACHES: &'static [&'static str] = &[#(#reaches),*];
            const TOOL_CALLS: &'static [&'static str] = &[#(#tool_calls),*];
            const TOOL_CALLABLE: bool = #tool_callable_lit;
            const REMOTE_ADMIN: bool = #remote_admin_lit;
            #role_const
            const REQUIRES_SECOND_FACTOR: bool = #second_factor_lit;
            type Args = #args_ty;
            type Output = #output_ty;
            #neutralize_fn
        }

        impl #crate_path::contract::OrcaOp for #zst_ident {
            const DOMAIN: &'static str = #domain;
            const VERB: &'static str = #verb;
        }

        #[#crate_path::async_trait::async_trait]
        impl #crate_path::contract::OrcaTool for #zst_ident {
            async fn run(
                #args_param,
                #ctx_param,
            ) -> #crate_path::anyhow::Result<#output_ty> {
                #local_only_reject_stanza
                #peer_dispatch_stanza
                #fn_ident(#args_forward, #ctx_param_name) #call_await
            }
        }

        #crate_path::inventory::submit! {
            #crate_path::tool_registry::ToolRegistration::of::<#zst_ident>()
        }

        #cli_block
        #openapi_block
    };

    Ok(expanded)
}

fn extract_ok_ty(ret: &ReturnType) -> Option<Type> {
    let ReturnType::Type(_, ty) = ret else {
        return None;
    };
    let path = match &**ty {
        Type::Path(tp) => &tp.path,
        _ => return None,
    };
    let last = path.segments.last()?;
    if last.ident != "Result" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    args.args.iter().find_map(|a| match a {
        syn::GenericArgument::Type(t) => Some(t.clone()),
        _ => None,
    })
}

fn snake_to_pascal(s: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;
    use syn::parse_quote;

    const GOOD_ID: &str = "019a5c1e-7b3a-7c4d-8e2f-0123456789ab";

    fn parse_id_attr(extra: &str) -> syn::Result<ToolAttr> {
        syn::parse_str(&format!(
            "domain = \"d\", verb = \"list\", description = \"d\"{extra}"
        ))
    }

    #[test]
    fn tool_attr_accepts_canonical_uuidv7_id() {
        let attr = parse_id_attr(&format!(", id = \"{GOOD_ID}\"")).unwrap();
        assert_eq!(attr.id.unwrap().value(), GOOD_ID);
    }

    #[test]
    fn tool_attr_id_is_optional() {
        assert!(parse_id_attr("").unwrap().id.is_none());
    }

    #[test]
    fn tool_attr_rejects_invalid_ids() {
        for bad in [
            "",
            "not-a-uuid",
            "019a5c1e-7b3a-4c4d-8e2f-0123456789ab",
            "019A5C1E-7B3A-7C4D-8E2F-0123456789AB",
            "019a5c1e7b3a7c4d8e2f0123456789ab",
            "019a5c1e-7b3a-7c4d-ce2f-0123456789ab",
            "019a5c1e-7b3a-7c4d-8e2f-0123456789a",
        ] {
            let err = parse_id_attr(&format!(", id = \"{bad}\"")).err();
            assert!(err.is_some(), "accepted {bad:?}");
        }
    }

    #[test]
    fn snake_to_pascal_capitalizes_single_word() {
        assert_eq!(snake_to_pascal("host"), "Host");
    }

    #[test]
    fn snake_to_pascal_handles_multiple_segments() {
        assert_eq!(snake_to_pascal("host_info_v2"), "HostInfoV2");
    }

    #[test]
    fn snake_to_pascal_handles_empty_string() {
        assert_eq!(snake_to_pascal(""), "");
    }

    #[test]
    fn snake_to_pascal_handles_leading_and_trailing_underscores() {
        assert_eq!(snake_to_pascal("_foo_"), "Foo");
    }

    #[test]
    fn tool_attr_description_is_a_string_literal() {
        let attr = parse_attr(quote!(domain = "x", verb = "y", description = "Does y.")).unwrap();
        assert_eq!(attr.description.value(), "Does y.");
        assert!(parse_attr(quote!(domain = "x", verb = "y", description = 3)).is_err());
    }

    #[test]
    fn extract_ok_ty_handles_result_single_arg() {
        let ret: ReturnType = parse_quote!(-> Result<u32>);
        let ty = extract_ok_ty(&ret).expect("ok type extracted");
        assert_eq!(quote!(#ty).to_string(), "u32");
    }

    #[test]
    fn extract_ok_ty_handles_result_two_args() {
        let ret: ReturnType = parse_quote!(-> Result<String, MyErr>);
        let ty = extract_ok_ty(&ret).unwrap();
        assert_eq!(quote!(#ty).to_string(), "String");
    }

    #[test]
    fn extract_ok_ty_returns_none_for_unit_return() {
        let ret: ReturnType = ReturnType::Default;
        assert!(extract_ok_ty(&ret).is_none());
    }

    #[test]
    fn extract_ok_ty_returns_none_for_non_result_path() {
        let ret: ReturnType = parse_quote!(-> Option<u32>);
        assert!(extract_ok_ty(&ret).is_none());
    }

    #[test]
    fn extract_ok_ty_returns_none_for_non_path_type() {
        let ret: ReturnType = parse_quote!(-> (u32, u32));
        assert!(extract_ok_ty(&ret).is_none());
    }

    #[test]
    fn extract_ok_ty_returns_none_for_path_without_angle_brackets() {
        let ret: ReturnType = parse_quote!(-> Result);
        assert!(extract_ok_ty(&ret).is_none());
    }

    fn parse_attr(ts: proc_macro2::TokenStream) -> syn::Result<ToolAttr> {
        syn::parse2(ts)
    }

    #[test]
    fn tool_attr_parses_minimum_required_fields() {
        let attr = parse_attr(quote!(description = "d", domain = "host", verb = "info")).unwrap();
        assert_eq!(attr.domain.value(), "host");
        assert_eq!(attr.verb.value(), "info");
        assert!(attr.remote_ok);
        assert!(attr.cli_mode.is_none());
        assert!(attr.role.is_none());
    }

    #[test]
    fn tool_attr_local_only_flips_remote_ok_off() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            local_only = true
        ))
        .unwrap();
        assert!(!attr.remote_ok);
    }

    #[test]
    fn tool_attr_local_only_false_is_noop() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            local_only = false
        ))
        .unwrap();
        assert!(attr.remote_ok);
    }

    #[test]
    fn tool_attr_parses_all_optional_fields() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            remote_ok = true,
            cli = manual,
            role = "admin"
        ))
        .unwrap();
        assert!(attr.remote_ok);
        assert_eq!(attr.cli_mode.unwrap().to_string(), "manual");
        assert_eq!(attr.role.unwrap().value(), "admin");
    }

    #[test]
    fn tool_attr_accepts_cli_as_string_literal() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            cli = "skip"
        ))
        .unwrap();
        assert_eq!(attr.cli_mode.unwrap().to_string(), "skip");
    }

    #[test]
    fn tool_attr_rejects_non_bool_remote_ok() {
        let err = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            remote_ok = "true"
        ))
        .err()
        .expect("expected parse error");
        assert!(err.to_string().contains("remote_ok"));
    }

    #[test]
    fn tool_attr_accepts_super_admin_role() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            role = "super-admin",
            local_only = true
        ))
        .unwrap();
        assert_eq!(attr.role.unwrap().value(), "super-admin");
        let err = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            role = "super-admin"
        ))
        .err()
        .expect("remote super-admin");
        assert!(err.to_string().contains("local_only"), "{err}");
    }

    #[test]
    fn tool_attr_rejects_invalid_role_value() {
        let err = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            role = "wizard"
        ))
        .err()
        .expect("expected parse error");
        assert!(err.to_string().contains("role must be"));
    }

    #[test]
    fn tool_attr_rejects_unknown_key() {
        let err = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            banana = "split"
        ))
        .err()
        .expect("expected parse error");
        assert!(err.to_string().contains("unknown key"));
    }

    #[test]
    fn tool_attr_rejects_missing_domain() {
        let err = parse_attr(quote!(description = "d", verb = "y"))
            .err()
            .expect("expected parse error");
        assert!(err.to_string().contains("missing `domain"));
    }

    #[test]
    fn tool_attr_rejects_missing_verb() {
        let err = parse_attr(quote!(description = "d", domain = "x"))
            .err()
            .expect("expected parse error");
        assert!(err.to_string().contains("missing `verb"));
    }

    #[test]
    fn tool_attr_rejects_empty_domain() {
        for empty in ["", " ", "\t"] {
            let err = parse_attr(quote!(description = "d", domain = #empty, verb = "update"))
                .err()
                .unwrap_or_else(|| panic!("expected empty domain {empty:?} to be rejected"));
            let msg = err.to_string();
            assert!(
                msg.contains("`domain` must not be empty"),
                "unexpected error for {empty:?}: {msg}"
            );
            assert!(
                msg.contains("CLI_ALIASES"),
                "error should point at the supported alternative: {msg}"
            );
        }
    }

    #[test]
    fn tool_attr_defaults_crate_path_to_plugin_toolkit() {
        let attr = parse_attr(quote!(description = "d", domain = "x", verb = "y")).unwrap();
        let crate_path = &attr.crate_path;
        let rendered = quote!(#crate_path).to_string();
        assert!(
            rendered.contains("plugin_toolkit"),
            "expected default crate_path to be ::plugin_toolkit, got: {rendered}"
        );
    }

    #[test]
    fn tool_attr_parses_crate_path_override() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            crate = ::macro_runtime
        ))
        .unwrap();
        let crate_path = &attr.crate_path;
        let rendered = quote!(#crate_path).to_string();
        assert!(
            rendered.contains("macro_runtime"),
            "expected crate_path to be ::macro_runtime, got: {rendered}"
        );
    }

    #[test]
    fn tool_attr_rejects_non_ident_cli_mode_expr() {
        let err = parse_attr(quote!(
            description = "d",
            domain = "x",
            verb = "y",
            cli = 42
        ))
        .err()
        .expect("expected parse error");
        assert!(err.to_string().contains("expected ident"));
    }

    fn ok_fn() -> ItemFn {
        parse_quote! {
            async fn host_info(args: HostInfoArgs, ctx: &ToolCtx) -> anyhow::Result<HostInfoOutput> {
                let _ = args;
                let _ = ctx;
                Ok(HostInfoOutput {})
            }
        }
    }

    fn attr_ok() -> ToolAttr {
        parse_attr(quote!(description = "d", domain = "host", verb = "info")).unwrap()
    }

    #[test]
    fn expand_emits_zst_and_orca_tool_def_for_minimal_input() {
        let out = expand(attr_ok(), ok_fn()).unwrap().to_string();
        assert!(out.contains("pub struct HostInfo"), "got: {out}");
        assert!(out.contains("OrcaToolDef"), "got: {out}");
        assert!(out.contains("\"host.info\""), "got: {out}");
        assert!(
            out.contains("const DESCRIPTION : & 'static str = \"d\""),
            "got: {out}"
        );
    }

    #[test]
    fn expand_with_remote_ok_emits_const_remote_ok_true() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "v",
            remote_ok = true
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("REMOTE_OK : bool = true"), "got: {out}");
    }

    #[test]
    fn dry_run_aware_defaults_off_and_is_settable() {
        let out = expand(attr_ok(), ok_fn()).unwrap().to_string();
        assert!(out.contains("DRY_RUN_AWARE : bool = false"), "got: {out}");
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "v",
            dry_run_aware = true
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("DRY_RUN_AWARE : bool = true"), "got: {out}");
    }

    #[test]
    fn expand_with_role_emits_required_role_override() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "v",
            role = "admin"
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(
            out.contains("REQUIRED_ROLE : & 'static str = \"admin\""),
            "got: {out}"
        );
    }

    #[test]
    fn expand_without_role_derives_required_role_from_verb() {
        let attr = parse_attr(quote!(description = "d", domain = "h", verb = "create")).unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(
            out.contains("REQUIRED_ROLE : & 'static str = \"admin\""),
            "got: {out}"
        );
    }

    #[test]
    fn a_write_shaped_verb_is_gated_and_admin_but_not_a_data_mutation() {
        let attr = parse_attr(quote!(description = "d", domain = "h", verb = "delete")).unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("EXECUTE_GATED : bool = true"), "got: {out}");
        assert!(out.contains("DATA_MUTATION : bool = false"), "got: {out}");
        assert!(
            out.contains("REQUIRED_ROLE : & 'static str = \"admin\""),
            "got: {out}"
        );
    }

    #[test]
    fn reaches_is_emitted_into_the_tool_def() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "list",
            reaches = ["h.vm_list", "h.vm_get"]
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(
            out.contains("REACHES : & 'static [& 'static str] = & [\"h.vm_list\" , \"h.vm_get\"]"),
            "got: {out}"
        );
    }

    #[test]
    fn reaches_defaults_to_empty() {
        let attr = parse_attr(quote!(description = "d", domain = "h", verb = "list")).unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(
            out.contains("REACHES : & 'static [& 'static str] = & []"),
            "got: {out}"
        );
    }

    #[test]
    fn reaches_rejects_empty_duplicate_and_non_array() {
        for ts in [
            quote!(domain = "h", verb = "list", reaches = [""]),
            quote!(domain = "h", verb = "list", reaches = ["a", "a"]),
            quote!(domain = "h", verb = "list", reaches = "a"),
            quote!(domain = "h", verb = "list", reaches = [1]),
        ] {
            assert!(parse_attr(ts).is_err());
        }
    }

    #[test]
    fn tool_calls_is_emitted_into_the_tool_def() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "list",
            tool_calls = ["service.create", "docker.*"]
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(
            out.contains(
                "TOOL_CALLS : & 'static [& 'static str] = & [\"service.create\" , \"docker.*\"]"
            ),
            "got: {out}"
        );
    }

    #[test]
    fn tool_callable_defaults_off_and_is_emitted_when_set() {
        let off = expand(
            parse_attr(quote!(description = "d", domain = "h", verb = "list")).unwrap(),
            ok_fn(),
        )
        .unwrap()
        .to_string();
        assert!(off.contains("TOOL_CALLABLE : bool = false"), "got: {off}");
        let on = expand(
            parse_attr(quote!(
                description = "d",
                domain = "h",
                verb = "list",
                tool_callable = true
            ))
            .unwrap(),
            ok_fn(),
        )
        .unwrap()
        .to_string();
        assert!(on.contains("TOOL_CALLABLE : bool = true"), "got: {on}");
        assert!(
            parse_attr(quote!(
                description = "d",
                domain = "h",
                verb = "list",
                tool_callable = "yes"
            ))
            .is_err()
        );
    }

    #[test]
    fn remote_admin_defaults_off_and_is_emitted_when_set() {
        let off = expand(
            parse_attr(quote!(description = "d", domain = "h", verb = "list")).unwrap(),
            ok_fn(),
        )
        .unwrap()
        .to_string();
        assert!(off.contains("REMOTE_ADMIN : bool = false"), "got: {off}");
        let on = expand(
            parse_attr(quote!(
                description = "d",
                domain = "h",
                verb = "list",
                remote_admin = true
            ))
            .unwrap(),
            ok_fn(),
        )
        .unwrap()
        .to_string();
        assert!(on.contains("REMOTE_ADMIN : bool = true"), "got: {on}");
        assert!(
            parse_attr(quote!(
                description = "d",
                domain = "h",
                verb = "list",
                remote_admin = "yes"
            ))
            .is_err()
        );
    }

    #[test]
    fn tool_calls_rejects_bad_globs_duplicates_and_non_array() {
        for ts in [
            quote!(domain = "h", verb = "list", tool_calls = [""]),
            quote!(domain = "h", verb = "list", tool_calls = ["*"]),
            quote!(domain = "h", verb = "list", tool_calls = [".*"]),
            quote!(domain = "h", verb = "list", tool_calls = ["a*.x"]),
            quote!(domain = "h", verb = "list", tool_calls = ["a", "a"]),
            quote!(domain = "h", verb = "list", tool_calls = "a"),
        ] {
            assert!(parse_attr(ts).is_err());
        }
    }

    #[test]
    fn data_mutation_is_set_only_when_declared() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "create",
            data_mutation = true
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("DATA_MUTATION : bool = true"), "got: {out}");
    }

    #[test]
    fn a_dotted_verb_is_classified_by_its_last_segment() {
        assert!(verb_shape::is_read_shaped("remediation.get"));
        assert!(verb_shape::is_read_shaped("update.status"));
        assert!(!verb_shape::is_read_shaped("remediation.set"));
        assert!(!verb_shape::is_read_shaped("share.repair-permissions"));
        assert!(!verb_shape::is_read_shaped("mount.create"));
    }

    #[test]
    fn a_read_shaped_verb_is_none_of_those() {
        for verb in ["health", "status", "logs", "history", "info", "exports"] {
            let attr = parse_attr(quote!(description = "d", domain = "h", verb = #verb)).unwrap();
            let out = expand(attr, ok_fn()).unwrap().to_string();
            assert!(
                out.contains("EXECUTE_GATED : bool = false"),
                "verb={verb} must not gate a read: {out}"
            );
            assert!(
                out.contains("DATA_MUTATION : bool = false"),
                "verb={verb} reads, so it mutates nothing: {out}"
            );
            assert!(
                out.contains("REQUIRED_ROLE : & 'static str = \"any\""),
                "verb={verb} got: {out}"
            );
        }
    }

    #[test]
    fn a_noun_shaped_write_verb_is_not_read_shaped() {
        assert!(!verb_shape::is_read_shaped("profile"));
        let attr = parse_attr(quote!(
            description = "d",
            domain = "system",
            verb = "profile"
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("DATA_MUTATION : bool = false"), "got: {out}");
        assert!(
            out.contains("REQUIRED_ROLE : & 'static str = \"admin\""),
            "got: {out}"
        );
        assert!(out.contains("EXECUTE_GATED : bool = true"), "got: {out}");
    }

    #[test]
    fn audit_is_read_shaped() {
        assert!(verb_shape::is_read_shaped("audit"));
        assert!(verb_shape::is_read_shaped("privilege.audit"));
        assert!(verb_shape::is_read_shaped("backends_check"));
    }

    #[test]
    fn risk_derives_low_for_reads_and_medium_otherwise_never_high() {
        for (verb, want) in [
            ("list", "Low"),
            ("health", "Low"),
            ("delete", "Medium"),
            ("create", "Medium"),
        ] {
            let attr = parse_attr(quote!(description = "d", domain = "h", verb = #verb)).unwrap();
            let out = expand(attr, ok_fn()).unwrap().to_string();
            assert!(
                out.contains(&format!("Risk :: {want} ;")),
                "verb={verb} got: {out}"
            );
        }
    }

    #[test]
    fn explicit_risk_wins_over_the_derivation() {
        for (lit, want) in [("low", "Low"), ("medium", "Medium"), ("high", "High")] {
            let attr =
                parse_attr(quote!(description = "d", domain = "h", verb = "delete", risk = #lit))
                    .unwrap();
            let out = expand(attr, ok_fn()).unwrap().to_string();
            assert!(
                out.contains(&format!("Risk :: {want} ;")),
                "risk={lit} got: {out}"
            );
        }
    }

    #[test]
    fn an_unknown_risk_is_a_compile_error() {
        let err = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "delete",
            risk = "critical"
        ))
        .err()
        .expect("must reject");
        assert!(err.to_string().contains("risk must be"), "got: {err}");
    }

    #[test]
    fn an_explicit_opt_out_still_wins_over_the_derivation() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "login",
            execute_gated = false
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("EXECUTE_GATED : bool = false"), "got: {out}");
    }

    #[test]
    fn an_explicit_data_mutation_opt_out_wins_over_the_derivation() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "delete",
            data_mutation = false
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(out.contains("DATA_MUTATION : bool = false"), "got: {out}");
        assert!(out.contains("EXECUTE_GATED : bool = true"), "got: {out}");
    }

    #[test]
    fn expand_without_role_derives_any_for_read_verbs() {
        for verb in ["list", "detail", "search"] {
            let attr = parse_attr(quote!(description = "d", domain = "h", verb = #verb)).unwrap();
            let out = expand(attr, ok_fn()).unwrap().to_string();
            assert!(
                out.contains("REQUIRED_ROLE : & 'static str = \"any\""),
                "verb={verb} got: {out}"
            );
        }
    }

    #[test]
    fn expand_cli_manual_skips_register_op_block() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "v",
            cli = manual
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(!out.contains("register_op"), "got: {out}");
    }

    #[test]
    fn expand_cli_skip_also_skips_register_op_block() {
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "v",
            cli = skip
        ))
        .unwrap();
        let out = expand(attr, ok_fn()).unwrap().to_string();
        assert!(!out.contains("register_op"), "got: {out}");
    }

    #[test]
    fn expand_default_cli_emits_register_op_block() {
        let out = expand(attr_ok(), ok_fn()).unwrap().to_string();
        assert!(out.contains("register_op"), "got: {out}");
    }

    #[test]
    fn expand_awaits_only_an_async_fn() {
        let sync_fn: ItemFn = parse_quote! {
            fn host_info(args: A, ctx: &ToolCtx) -> anyhow::Result<O> { unimplemented!() }
        };
        let async_fn: ItemFn = parse_quote! {
            async fn host_info(args: A, ctx: &ToolCtx) -> anyhow::Result<O> { unimplemented!() }
        };
        let awaits = |item| {
            expand(attr_ok(), item)
                .map(|t| t.to_string().matches(". await").count())
                .unwrap_or_default()
        };
        assert_eq!(awaits(async_fn), awaits(sync_fn) + 1);
    }

    #[test]
    fn expand_rejects_fn_with_no_args() {
        let item: ItemFn = parse_quote! {
            async fn host_info() -> anyhow::Result<O> { unimplemented!() }
        };
        let err = expand(attr_ok(), item).expect_err("expected parse error");
        assert!(err.to_string().contains("expected first param"));
    }

    #[test]
    fn expand_rejects_unparseable_return_type() {
        let item: ItemFn = parse_quote! {
            async fn host_info(args: A, ctx: &ToolCtx) -> Option<O> { unimplemented!() }
        };
        let err = expand(attr_ok(), item).expect_err("expected parse error");
        assert!(err.to_string().contains("Result"));
    }

    #[test]
    fn expand_underscored_args_param_uses_discarded_binding() {
        let item: ItemFn = parse_quote! {
            async fn host_info(_args: A, ctx: &ToolCtx) -> anyhow::Result<O> {
                let _ = ctx;
                unimplemented!()
            }
        };
        let out = expand(attr_ok(), item).unwrap().to_string();
        assert!(out.contains("_args"), "got: {out}");
    }

    #[test]
    fn expand_with_only_one_arg_treats_missing_ctx_as_none_branch() {
        let item: ItemFn = parse_quote! {
            async fn host_info(args: A) -> anyhow::Result<O> {
                let _ = args;
                unimplemented!()
            }
        };
        let out = expand(attr_ok(), item).unwrap().to_string();
        assert!(out.contains("HostInfo"));
    }

    #[test]
    fn expand_to_tokens_ok_returns_expansion() {
        let ts = expand_to_tokens(attr_ok(), ok_fn()).to_string();
        assert!(ts.contains("HostInfo"));
    }

    #[test]
    fn expand_to_tokens_err_returns_compile_error() {
        let item: ItemFn = parse_quote! {
            async fn host_info() -> anyhow::Result<O> { unimplemented!() }
        };
        let ts = expand_to_tokens(attr_ok(), item).to_string();
        assert!(ts.contains("compile_error"), "got: {ts}");
    }

    #[test]
    fn expand_handles_non_ident_args_pattern() {
        let item: ItemFn = parse_quote! {
            async fn host_info((a, b): (u32, u32), ctx: &ToolCtx) -> anyhow::Result<O> {
                let _ = (a, b, ctx);
                unimplemented!()
            }
        };
        let out = expand(attr_ok(), item).unwrap().to_string();
        assert!(out.contains("__orca_args"), "got: {out}");
    }

    #[test]
    fn extract_ok_ty_skips_non_type_generic_args() {
        let ret: ReturnType = parse_quote!(-> Result<'a, T>);
        let ty = extract_ok_ty(&ret).expect("ok type extracted");
        assert_eq!(quote!(#ty).to_string(), "T");
    }

    #[test]
    fn tool_attr_requires_description() {
        let err = parse_attr(quote!(domain = "x", verb = "y"))
            .err()
            .expect("missing description must be rejected");
        assert!(err.to_string().contains("description"), "got: {err}");
    }

    #[test]
    fn doc_comment_on_tool_fn_is_rejected() {
        let item: ItemFn = parse_quote! {
            #[doc = "x"]
            async fn host_info(args: A, ctx: &ToolCtx) -> anyhow::Result<O> {
                let _ = (args, ctx);
                unimplemented!()
            }
        };
        let Err(err) = expand(attr_ok(), item) else {
            panic!("doc comment must be rejected");
        };
        assert!(
            err.to_string()
                .contains("doc comments are not descriptions"),
            "got: {err}"
        );
    }

    #[test]
    fn doc_comment_on_endpoint_tool_fn_is_rejected() {
        let out = endpoint_tool::expand(
            quote! { domain = "d", verb = "v", description = "d" },
            quote! {
                #[doc = "x"]
                async fn t(client: Client) -> Result<()> { Ok(()) }
            },
        )
        .to_string();
        assert!(
            out.contains("doc comments are not descriptions"),
            "got: {out}"
        );
    }

    #[test]
    fn tool_attr_rejects_duplicate_description() {
        let err = parse_attr(quote!(
            domain = "x",
            verb = "y",
            description = "a",
            description = "b"
        ))
        .err()
        .expect("duplicate description must be rejected");
        assert!(err.to_string().contains("duplicate"), "got: {err}");
    }

    #[test]
    fn tool_attr_rejects_empty_description() {
        let err = parse_attr(quote!(domain = "x", verb = "y", description = "  "))
            .err()
            .expect("empty description must be rejected");
        assert!(err.to_string().contains("must not be empty"), "got: {err}");
    }

    #[test]
    fn expand_emits_attribute_description() {
        let attr = parse_attr(quote!(
            domain = "host",
            verb = "info",
            description = "Host facts."
        ))
        .unwrap();
        let item: ItemFn = parse_quote! {
            async fn host_info(args: A, ctx: &ToolCtx) -> anyhow::Result<O> {
                let _ = (args, ctx);
                unimplemented!()
            }
        };
        let out = expand(attr, item).unwrap().to_string();
        assert!(out.contains("\"Host facts.\""), "got: {out}");
    }

    #[test]
    fn endpoint_tool_generates_args_struct_and_wrapper() {
        let out = endpoint_tool::expand(
            quote! { domain = "home-assistant", verb = "entities", description = "List entities." },
            quote! {
                async fn ha_entities(client: Client, #[arg(long)] domain: Option<String>) -> Result<JsonAny> {
                    Ok(client.entity_list(domain.as_deref()).await?.into())
                }
            },
        )
        .to_string();
        assert!(out.contains("struct HaEntitiesArgs"), "got: {out}");
        assert!(out.contains("pub endpoint : String") || out.contains("pub endpoint: String"));
        assert!(out.contains("pub domain : Option") || out.contains("pub domain: Option"));
        assert!(out.contains("orca_struct (args)") || out.contains("orca_struct(args)"));
        assert!(out.contains("orca_tool"));
        assert!(
            out.contains("make_client (& args . endpoint)")
                || out.contains("make_client(&args.endpoint)")
        );
        assert!(
            out.contains("let domain = args . domain") || out.contains("let domain = args.domain")
        );
        assert!(out.contains("List entities"));
    }

    #[test]
    fn endpoint_tool_honors_resolve_override() {
        let out = endpoint_tool::expand(
            quote! { domain = "d", verb = "v", description = "d", resolve = my_client },
            quote! {
                async fn t(client: C) -> Result<()> { Ok(()) }
            },
        )
        .to_string();
        assert!(
            out.contains("my_client (& args . endpoint)")
                || out.contains("my_client(&args.endpoint)")
        );
        assert!(!out.contains("resolve ="), "got: {out}");
    }

    #[test]
    fn endpoint_tool_rejects_missing_client_param() {
        let out = endpoint_tool::expand(
            quote! { domain = "d", verb = "v", description = "d" },
            quote! { async fn t() -> Result<()> { Ok(()) } },
        )
        .to_string();
        assert!(out.contains("compile_error"), "got: {out}");
    }
}
