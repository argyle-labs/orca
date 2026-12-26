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

struct RemotePolicy {
    ok: bool,
    admin: bool,
}

impl Default for RemotePolicy {
    fn default() -> Self {
        Self {
            ok: true,
            admin: false,
        }
    }
}

#[derive(Default)]
struct DryRunPolicy {
    aware: bool,
    neutralize: Option<syn::Path>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Availability {
    #[default]
    Always,
    DevOnly,
}

#[derive(Default)]
struct AuthPolicy {
    role: Option<LitStr>,
    owner: Option<LitStr>,
    second_factor: bool,
    sensitive: bool,
}

struct ToolAttr {
    domain: LitStr,
    verb: LitStr,
    cli_mode: Option<Ident>,
    remote: RemotePolicy,
    refresh_runtime: bool,
    data_mutation: Option<bool>,
    execute_gated: Option<bool>,
    dry_run: DryRunPolicy,
    reaches: Vec<LitStr>,
    tool_calls: Vec<LitStr>,
    tool_callable: bool,
    auth: AuthPolicy,
    availability: Availability,
    id: LitStr,
    risk: Option<&'static str>,
    title: Option<LitStr>,
    description: LitStr,
    crate_path: syn::Path,
}

#[derive(Default)]
struct ToolAttrBuilder {
    domain: Option<LitStr>,
    verb: Option<LitStr>,
    cli_mode: Option<Ident>,
    remote: RemotePolicy,
    refresh_runtime: bool,
    data_mutation: Option<bool>,
    execute_gated: Option<bool>,
    dry_run: DryRunPolicy,
    reaches: Vec<LitStr>,
    tool_calls: Vec<LitStr>,
    tool_callable: bool,
    auth: AuthPolicy,
    availability: Availability,
    id: Option<LitStr>,
    risk: Option<&'static str>,
    title: Option<LitStr>,
    description: Option<LitStr>,
    crate_path: Option<syn::Path>,
}

impl ToolAttrBuilder {
    fn apply(&mut self, nv: &MetaNameValue) -> syn::Result<()> {
        let key = nv
            .path
            .get_ident()
            .ok_or_else(|| syn::Error::new_spanned(&nv.path, "expected ident"))?
            .to_string();
        let value = &nv.value;
        match key.as_str() {
            "domain" => self.domain = Some(parse_domain(value)?),
            "verb" => self.verb = Some(lit_str(value)?),
            "remote_ok" => self.remote.ok = lit_bool(value, "remote_ok")?,
            "local_only" => {
                if lit_bool(value, "local_only")? {
                    self.remote.ok = false;
                }
            }
            "refresh_runtime" => self.refresh_runtime = lit_bool(value, "refresh_runtime")?,
            "data_mutation" => self.data_mutation = Some(lit_bool(value, "data_mutation")?),
            "execute_gated" => self.execute_gated = Some(lit_bool(value, "execute_gated")?),
            "dry_run_aware" => self.dry_run.aware = lit_bool(value, "dry_run_aware")?,
            "dry_run_neutralize" => self.dry_run.neutralize = Some(parse_path(value)?),
            "reaches" => push_reaches(&mut self.reaches, value)?,
            "tool_callable" => self.tool_callable = lit_bool(value, "tool_callable")?,
            "remote_admin" => self.remote.admin = lit_bool(value, "remote_admin")?,
            "tool_calls" => push_tool_calls(&mut self.tool_calls, value)?,
            "role" => self.auth.role = Some(parse_role(value)?),
            "owner" => self.auth.owner = Some(lit_str(value)?),
            "second_factor" => self.auth.second_factor = lit_bool(value, "second_factor")?,
            "sensitive" => self.auth.sensitive = lit_bool(value, "sensitive")?,
            "dev_only" => {
                if lit_bool(value, "dev_only")? {
                    self.availability = Availability::DevOnly;
                }
            }
            "id" => self.id = Some(parse_id(value)?),
            "risk" => self.risk = Some(parse_risk(value)?),
            "title" => self.title = Some(lit_str(value)?),
            "description" => {
                if self.description.is_some() {
                    return Err(syn::Error::new_spanned(&nv.path, "duplicate `description`"));
                }
                self.description = Some(parse_description(value)?);
            }
            "crate" => self.crate_path = Some(parse_path(value)?),
            "cli" => self.cli_mode = Some(parse_cli_mode(value)?),
            other => {
                return Err(syn::Error::new_spanned(
                    &nv.path,
                    format!("unknown key: {other}"),
                ));
            }
        }
        Ok(())
    }

    fn build(self) -> syn::Result<ToolAttr> {
        if self.remote.ok
            && self
                .auth
                .role
                .as_ref()
                .is_some_and(|r| r.value() == "super-admin")
        {
            return Err(syn::Error::new(
                Span::call_site(),
                "role = \"super-admin\" requires local_only = true",
            ));
        }
        let domain = self
            .domain
            .ok_or_else(|| syn::Error::new(Span::call_site(), "missing `domain = \"…\"`"))?;
        let verb = self
            .verb
            .ok_or_else(|| syn::Error::new(Span::call_site(), "missing `verb = \"…\"`"))?;
        let id = self
            .id
            .ok_or_else(|| missing_id(&domain.value(), &verb.value()))?;
        Ok(ToolAttr {
            domain,
            verb,
            cli_mode: self.cli_mode,
            remote: self.remote,
            refresh_runtime: self.refresh_runtime,
            data_mutation: self.data_mutation,
            execute_gated: self.execute_gated,
            dry_run: self.dry_run,
            reaches: self.reaches,
            tool_calls: self.tool_calls,
            tool_callable: self.tool_callable,
            auth: self.auth,
            availability: self.availability,
            id,
            risk: self.risk,
            title: self.title,
            description: self.description.ok_or_else(|| {
                syn::Error::new(Span::call_site(), "missing `description = \"…\"`")
            })?,
            crate_path: self
                .crate_path
                .unwrap_or_else(derive_support::default_crate_path),
        })
    }
}

impl Parse for ToolAttr {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let items = Punctuated::<MetaNameValue, Token![,]>::parse_terminated(input)?;
        let mut builder = ToolAttrBuilder::default();
        for nv in &items {
            builder.apply(nv)?;
        }
        builder.build()
    }
}

fn lit_bool(value: &Expr, key: &str) -> syn::Result<bool> {
    if let Expr::Lit(ExprLit {
        lit: Lit::Bool(b), ..
    }) = value
    {
        Ok(b.value)
    } else {
        Err(syn::Error::new_spanned(
            value,
            format!("{key} expects a bool literal"),
        ))
    }
}

fn missing_id(domain: &str, verb: &str) -> syn::Error {
    let suggested = derive_support::derived_tool_id(&format!("{domain}.{verb}"));
    syn::Error::new(
        Span::call_site(),
        format!(
            "missing `id`: every tool needs a stable lowercase UUIDv7 that never changes, \
             even if the tool is renamed. Add `id = \"{suggested}\"` (derived from \
             `{domain}.{verb}`) to this #[orca_tool]."
        ),
    )
}

fn parse_domain(value: &Expr) -> syn::Result<LitStr> {
    let d = lit_str(value)?;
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
    Ok(d)
}

fn lit_str_array<'a>(value: &'a Expr, key: &str) -> syn::Result<&'a syn::ExprArray> {
    if let Expr::Array(arr) = value {
        Ok(arr)
    } else {
        Err(syn::Error::new_spanned(
            value,
            format!("{key} expects an array of string literals"),
        ))
    }
}

fn push_reaches(reaches: &mut Vec<LitStr>, value: &Expr) -> syn::Result<()> {
    for e in &lit_str_array(value, "reaches")?.elems {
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
    Ok(())
}

fn push_tool_calls(tool_calls: &mut Vec<LitStr>, value: &Expr) -> syn::Result<()> {
    for e in &lit_str_array(value, "tool_calls")?.elems {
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
    Ok(())
}

fn parse_role(value: &Expr) -> syn::Result<LitStr> {
    let s = lit_str(value)?;
    match s.value().as_str() {
        "any" | "read" | "admin" | "super-admin" => Ok(s),
        other => Err(syn::Error::new_spanned(
            value,
            format!("role must be \"any\", \"read\", \"admin\", or \"super-admin\", got {other:?}"),
        )),
    }
}

fn parse_id(value: &Expr) -> syn::Result<LitStr> {
    let s = lit_str(value)?;
    if !is_canonical_uuidv7(&s.value()) {
        return Err(syn::Error::new_spanned(
            &s,
            format!(
                "id must be a lowercase canonical UUIDv7, got {:?}",
                s.value()
            ),
        ));
    }
    Ok(s)
}

fn parse_risk(value: &Expr) -> syn::Result<&'static str> {
    match lit_str(value)?.value().as_str() {
        "low" => Ok("Low"),
        "medium" => Ok("Medium"),
        "high" => Ok("High"),
        other => Err(syn::Error::new_spanned(
            value,
            format!("risk must be \"low\", \"medium\", or \"high\", got {other:?}"),
        )),
    }
}

fn parse_description(value: &Expr) -> syn::Result<LitStr> {
    let d = lit_str(value)?;
    if d.value().trim().is_empty() {
        return Err(syn::Error::new_spanned(
            value,
            "`description` must not be empty",
        ));
    }
    Ok(d)
}

fn parse_cli_mode(value: &Expr) -> syn::Result<Ident> {
    if let Expr::Path(p) = value {
        return p
            .path
            .get_ident()
            .cloned()
            .ok_or_else(|| syn::Error::new_spanned(value, "expected ident"));
    }
    if let Expr::Lit(ExprLit {
        lit: Lit::Str(s), ..
    }) = value
    {
        return Ok(Ident::new(&s.value(), s.span()));
    }
    Err(syn::Error::new_spanned(value, "expected ident"))
}

#[cfg(not(test))]
#[proc_macro_attribute]
pub fn orca_tool(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = parse_macro_input!(attr as ToolAttr);
    let item = parse_macro_input!(item as ItemFn);
    expand_to_tokens(&attr, &item).into()
}

fn expand_to_tokens(attr: &ToolAttr, item: &ItemFn) -> TokenStream2 {
    match expand(attr, item) {
        Ok(ts) => ts,
        Err(e) => e.to_compile_error(),
    }
}

struct ToolFn {
    fn_ident: Ident,
    zst_ident: Ident,
    args_pat: Box<Pat>,
    args_ty: Type,
    output_ty: Type,
    fallible: bool,
}

struct ToolFacts {
    tool_name: String,
    read_shaped: bool,
    execute_gated: bool,
}

struct ArgsBinding {
    param: TokenStream2,
    forward: TokenStream2,
}

fn ctx_ident() -> Ident {
    Ident::new("ctx", Span::call_site())
}

fn inspect_tool_fn(item: &ItemFn) -> syn::Result<ToolFn> {
    if let Some(doc) = item.attrs.iter().find(|a| is_doc_comment(a)) {
        return Err(syn::Error::new_spanned(
            doc,
            "doc comments are not descriptions; use `#[orca_tool(..., description = \"...\")]`",
        ));
    }
    let fn_ident = item.sig.ident.clone();
    let zst_ident = Ident::new(&snake_to_pascal(&fn_ident.to_string()), fn_ident.span());
    let Some(FnArg::Typed(PatType { pat, ty, .. })) = item.sig.inputs.first() else {
        return Err(syn::Error::new_spanned(
            &item.sig.inputs,
            "expected first param `args: ArgsTy`",
        ));
    };
    let ReturnType::Type(_, ret_ty) = &item.sig.output else {
        return Err(syn::Error::new_spanned(
            &item.sig.output,
            "expected `-> OutputTy`, `-> Result<OutputTy>` or `-> Result<OutputTy, _>`",
        ));
    };
    let (output_ty, fallible) = extract_ok_ty(&item.sig.output)
        .map_or_else(|| ((**ret_ty).clone(), false), |ok_ty| (ok_ty, true));
    Ok(ToolFn {
        fn_ident,
        zst_ident,
        args_pat: pat.clone(),
        args_ty: (**ty).clone(),
        output_ty,
        fallible,
    })
}

fn args_binding(args_pat: &Pat, args_ty: &Type) -> ArgsBinding {
    if let Pat::Ident(p) = args_pat {
        if p.ident.to_string().starts_with('_') {
            return ArgsBinding {
                param: quote! { _args: #args_ty },
                forward: quote! { _args },
            };
        }
        let id = &p.ident;
        return ArgsBinding {
            param: quote! { #args_pat: #args_ty },
            forward: quote! { #id },
        };
    }
    ArgsBinding {
        param: quote! { __orca_args: #args_ty },
        forward: quote! { __orca_args },
    }
}

fn optional_lit(lit: Option<&LitStr>) -> TokenStream2 {
    lit.map_or_else(
        || quote! { ::core::option::Option::None },
        |s| quote! { ::core::option::Option::Some(#s) },
    )
}

fn expand(attr: &ToolAttr, item: &ItemFn) -> syn::Result<TokenStream2> {
    let tool = inspect_tool_fn(item)?;
    if attr.refresh_runtime && !attr.remote.ok {
        return Err(syn::Error::new_spanned(
            &item.sig.inputs,
            "refresh_runtime=true is meaningless on a local_only tool",
        ));
    }
    let read_shaped = verb_shape::is_read_shaped(attr.verb.value().as_str());
    let facts = ToolFacts {
        tool_name: format!("{}.{}", attr.domain.value(), attr.verb.value()),
        read_shaped,
        execute_gated: attr.execute_gated.unwrap_or(!read_shaped),
    };
    let binding = args_binding(&tool.args_pat, &tool.args_ty);
    let crate_path = &attr.crate_path;
    let ToolFn {
        fn_ident,
        zst_ident,
        output_ty,
        ..
    } = &tool;
    let ArgsBinding { param, forward } = &binding;
    let ctx = ctx_ident();
    let call_await = item.sig.asyncness.map(|_| quote! { .await });
    let call = quote! { #fn_ident(#forward, #ctx) #call_await };
    let invoke = if tool.fallible {
        call
    } else {
        quote! { ::core::result::Result::Ok(#call) }
    };
    let tool_def = tool_def_impl(attr, &tool, &facts);
    let local_only_reject = local_only_reject_stanza(attr, &facts);
    let peer_dispatch = peer_dispatch_stanza(attr, &tool, &facts, forward);
    let cli_block = cli_block(attr, zst_ident);
    let domain = &attr.domain;
    let verb = &attr.verb;
    let title_tokens = optional_lit(attr.title.as_ref());

    Ok(quote! {
        #item

        pub struct #zst_ident;

        #tool_def

        impl #crate_path::contract::OrcaOp for #zst_ident {
            const DOMAIN: &'static str = #domain;
            const VERB: &'static str = #verb;
        }

        #[#crate_path::async_trait::async_trait]
        impl #crate_path::contract::OrcaTool for #zst_ident {
            async fn run(
                #param,
                #ctx: &#crate_path::contract::ToolCtx,
            ) -> #crate_path::anyhow::Result<#output_ty> {
                #local_only_reject
                #peer_dispatch
                #invoke
            }
        }

        #crate_path::inventory::submit! {
            #crate_path::tool_registry::ToolRegistration::of::<#zst_ident>()
        }

        #cli_block

        #crate_path::inventory::submit! {
            #crate_path::tool_registry::OpenApiToolRegistration::of::<#zst_ident>(#title_tokens, #domain)
        }
    })
}

fn tool_def_impl(attr: &ToolAttr, tool: &ToolFn, facts: &ToolFacts) -> TokenStream2 {
    let crate_path = &attr.crate_path;
    let ToolFn {
        zst_ident,
        args_ty,
        output_ty,
        ..
    } = tool;
    let tool_name = &facts.tool_name;
    let execute_gated = facts.execute_gated;
    let description = &attr.description;
    let id = &attr.id;
    let remote_ok = attr.remote.ok;
    let remote_admin = attr.remote.admin;
    let data_mutation = attr.data_mutation.unwrap_or(false);
    let dry_run_aware = attr.dry_run.aware;
    let tool_callable = attr.tool_callable;
    let second_factor = attr.auth.second_factor;
    let sensitive = attr.auth.sensitive;
    let dev_only = attr.availability == Availability::DevOnly;
    let reaches = &attr.reaches;
    let tool_calls = &attr.tool_calls;
    let risk_variant = Ident::new(
        attr.risk
            .unwrap_or(if facts.read_shaped { "Low" } else { "Medium" }),
        Span::call_site(),
    );
    let role_const = attr.auth.role.as_ref().map_or_else(
        || {
            let derived = if facts.read_shaped { "any" } else { "admin" };
            quote! { const REQUIRED_ROLE: &'static str = #derived; }
        },
        |s| quote! { const REQUIRED_ROLE: &'static str = #s; },
    );
    let owner_fn = owner_stanza(attr, args_ty);
    let neutralize_fn = attr.dry_run.neutralize.as_ref().map_or_else(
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
    quote! {
        impl #crate_path::contract::OrcaToolDef for #zst_ident {
            const ID: &'static str = #id;
            const NAME: &'static str = #tool_name;
            const DESCRIPTION: &'static str = #description;
            const REMOTE_OK: bool = #remote_ok;
            const LOCAL_ONLY: bool = !#remote_ok;
            const DATA_MUTATION: bool = #data_mutation;
            const EXECUTE_GATED: bool = #execute_gated;
            const RISK: #crate_path::contract::Risk = #crate_path::contract::Risk::#risk_variant;
            const DRY_RUN_AWARE: bool = #dry_run_aware;
            const REACHES: &'static [&'static str] = &[#(#reaches),*];
            const TOOL_CALLS: &'static [&'static str] = &[#(#tool_calls),*];
            const TOOL_CALLABLE: bool = #tool_callable;
            const REMOTE_ADMIN: bool = #remote_admin;
            const DEV_ONLY: bool = #dev_only;
            #role_const
            const REQUIRES_SECOND_FACTOR: bool = #second_factor;
            const SENSITIVE: bool = #sensitive;
            type Args = #args_ty;
            type Output = #output_ty;
            #neutralize_fn
            #owner_fn
        }
    }
}

fn owner_stanza(attr: &ToolAttr, args_ty: &Type) -> TokenStream2 {
    let crate_path = &attr.crate_path;
    attr.auth.owner.as_ref().map_or_else(
        || quote! {},
        |scope| {
            quote! {
                const OWNER_SCOPE: ::core::option::Option<&'static str> =
                    ::core::option::Option::Some(#scope);
                fn owned_target(args: &Self::Args) -> ::core::option::Option<::std::string::String> {
                    ::core::option::Option::Some(
                        <#args_ty as #crate_path::contract::OwnedTarget>::owned_target(args),
                    )
                }
            }
        },
    )
}

fn local_only_reject_stanza(attr: &ToolAttr, facts: &ToolFacts) -> TokenStream2 {
    if attr.remote.ok {
        return quote! {};
    }
    let crate_path = &attr.crate_path;
    let ctx = ctx_ident();
    let tool_name = &facts.tool_name;
    quote! {
        if let ::core::option::Option::Some(__peer) = #ctx.peer() {
            return ::core::result::Result::Err(#crate_path::anyhow::anyhow!(
                "tool `{}` is local_only and cannot be dispatched to peer `{}`",
                #tool_name, __peer,
            ));
        }
    }
}

fn refresh_runtime_stanza(attr: &ToolAttr) -> TokenStream2 {
    if !attr.refresh_runtime {
        return quote! {};
    }
    let crate_path = &attr.crate_path;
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
}

fn forward_dry_run_stanzas(
    attr: &ToolAttr,
    zst_ident: &Ident,
    execute_gated: bool,
) -> (TokenStream2, TokenStream2) {
    if !execute_gated && !attr.dry_run.aware {
        return (quote! {}, quote! {});
    }
    let crate_path = &attr.crate_path;
    let ctx = ctx_ident();
    let neutralize = quote! {
        if #ctx.dry_run() {
            <#zst_ident as #crate_path::contract::OrcaToolDef>::neutralize_for_dry_run(&mut __fwd_args);
        }
    };
    let field = if execute_gated {
        quote! { if #ctx.dry_run() { #crate_path::contract::plan::DRY_RUN_FIELD } else { #crate_path::contract::plan::EXECUTE_FIELD } }
    } else {
        quote! { #crate_path::contract::plan::DRY_RUN_FIELD }
    };
    let guard = if execute_gated {
        quote! {}
    } else {
        quote! { #ctx.dry_run() && }
    };
    let flag = quote! {
        let mut __args_value = __args_value;
        if #guard let ::core::option::Option::Some(__obj) = __args_value.as_object_mut()
        {
            __obj.insert(
                ::std::string::ToString::to_string(#field),
                #crate_path::serde_json::Value::Bool(true),
            );
        }
    };
    (neutralize, flag)
}

fn peer_dispatch_stanza(
    attr: &ToolAttr,
    tool: &ToolFn,
    facts: &ToolFacts,
    args_forward: &TokenStream2,
) -> TokenStream2 {
    if !attr.remote.ok {
        return quote! {};
    }
    let crate_path = &attr.crate_path;
    let ctx = ctx_ident();
    let tool_name = &facts.tool_name;
    let output_ty = &tool.output_ty;
    let (forward_dry_run, forward_flag) =
        forward_dry_run_stanzas(attr, &tool.zst_ident, facts.execute_gated);
    let fwd_args_mutability = if forward_dry_run.is_empty() {
        quote! {}
    } else {
        quote! { mut }
    };
    let refresh_runtime = refresh_runtime_stanza(attr);
    quote! {
        if let ::core::option::Option::Some(__peer_id) =
            #ctx.peer().map(::std::string::ToString::to_string)
        {
            let __svc = #ctx
                .service::<::std::sync::Arc<dyn #crate_path::contract::RemoteExec>>()?;
            let #fwd_args_mutability __fwd_args = #args_forward;
            #forward_dry_run
            let __args_value = #crate_path::serde_json::to_value(&__fwd_args)
                .map_err(|e| #crate_path::anyhow::anyhow!("peer_dispatch: serialize args: {e}"))?;
            #forward_flag
            let __out_value = __svc
                .exec(
                    &__peer_id,
                    #tool_name,
                    __args_value,
                    #crate_path::contract::RemoteCallOrigin {
                        caller: #ctx.relay_caller(),
                        correlation_id: #ctx.correlation_id().map(::std::string::ToString::to_string),
                    },
                )
                .await?;
            let __out: #output_ty = #crate_path::serde_json::from_value(__out_value)
                .map_err(|e| #crate_path::anyhow::anyhow!(
                    "peer_dispatch: decode {} output from peer {}: {}",
                    #tool_name, __peer_id, e,
                ))?;
            #refresh_runtime
            return ::core::result::Result::Ok(__out);
        }
    }
}

fn cli_block(attr: &ToolAttr, zst_ident: &Ident) -> TokenStream2 {
    if let Some("manual" | "skip") = attr.cli_mode.as_ref().map(ToString::to_string).as_deref() {
        return quote! {};
    }
    let crate_path = &attr.crate_path;
    let domain = &attr.domain;
    let verb = &attr.verb;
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
}

fn extract_ok_ty(ret: &ReturnType) -> Option<Type> {
    let ReturnType::Type(_, ty) = ret else {
        return None;
    };
    let Type::Path(tp) = &**ty else {
        return None;
    };
    let last = tp.path.segments.last()?;
    if last.ident != "Result" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    args.args.iter().find_map(|a| {
        if let syn::GenericArgument::Type(t) = a {
            Some(t.clone())
        } else {
            None
        }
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
        assert_eq!(attr.id.value(), GOOD_ID);
    }

    #[test]
    fn a_tool_without_an_id_is_a_compile_error_naming_the_id_to_add() {
        let Err(err) = parse_id_attr("") else {
            panic!("a tool without an id must not parse");
        };
        let suggested = derive_support::derived_tool_id("d.list");
        let message = err.to_string();
        assert!(message.starts_with("missing `id`"), "{message}");
        assert!(
            message.contains(&format!("id = \"{suggested}\"")),
            "{message}"
        );
        assert!(
            err.to_compile_error().to_string().contains("compile_error"),
            "{message}"
        );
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
        let mut with_id = quote!(id = #GOOD_ID,);
        with_id.extend(ts);
        syn::parse2(with_id)
    }

    #[test]
    fn tool_attr_parses_minimum_required_fields() {
        let attr = parse_attr(quote!(description = "d", domain = "host", verb = "info")).unwrap();
        assert_eq!(attr.domain.value(), "host");
        assert_eq!(attr.verb.value(), "info");
        assert!(attr.remote.ok);
        assert!(attr.cli_mode.is_none());
        assert!(attr.auth.role.is_none());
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
        assert!(!attr.remote.ok);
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
        assert!(attr.remote.ok);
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
        assert!(attr.remote.ok);
        assert_eq!(attr.cli_mode.unwrap().to_string(), "manual");
        assert_eq!(attr.auth.role.unwrap().value(), "admin");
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
        assert_eq!(attr.auth.role.unwrap().value(), "super-admin");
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
        let out = expand(&attr_ok(), &ok_fn()).unwrap().to_string();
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
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
        assert!(out.contains("REMOTE_OK : bool = true"), "got: {out}");
    }

    #[test]
    fn dry_run_aware_defaults_off_and_is_settable() {
        let out = expand(&attr_ok(), &ok_fn()).unwrap().to_string();
        assert!(out.contains("DRY_RUN_AWARE : bool = false"), "got: {out}");
        let attr = parse_attr(quote!(
            description = "d",
            domain = "h",
            verb = "v",
            dry_run_aware = true
        ))
        .unwrap();
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
        assert!(
            out.contains("REQUIRED_ROLE : & 'static str = \"admin\""),
            "got: {out}"
        );
    }

    #[test]
    fn expand_without_role_derives_required_role_from_verb() {
        let attr = parse_attr(quote!(description = "d", domain = "h", verb = "create")).unwrap();
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
        assert!(
            out.contains("REQUIRED_ROLE : & 'static str = \"admin\""),
            "got: {out}"
        );
    }

    #[test]
    fn a_write_shaped_verb_is_gated_and_admin_but_not_a_data_mutation() {
        let attr = parse_attr(quote!(description = "d", domain = "h", verb = "delete")).unwrap();
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
        assert!(
            out.contains("REACHES : & 'static [& 'static str] = & [\"h.vm_list\" , \"h.vm_get\"]"),
            "got: {out}"
        );
    }

    #[test]
    fn reaches_defaults_to_empty() {
        let attr = parse_attr(quote!(description = "d", domain = "h", verb = "list")).unwrap();
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
            &parse_attr(quote!(description = "d", domain = "h", verb = "list")).unwrap(),
            &ok_fn(),
        )
        .unwrap()
        .to_string();
        assert!(off.contains("TOOL_CALLABLE : bool = false"), "got: {off}");
        let on = expand(
            &parse_attr(quote!(
                description = "d",
                domain = "h",
                verb = "list",
                tool_callable = true
            ))
            .unwrap(),
            &ok_fn(),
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
            &parse_attr(quote!(description = "d", domain = "h", verb = "list")).unwrap(),
            &ok_fn(),
        )
        .unwrap()
        .to_string();
        assert!(off.contains("REMOTE_ADMIN : bool = false"), "got: {off}");
        let on = expand(
            &parse_attr(quote!(
                description = "d",
                domain = "h",
                verb = "list",
                remote_admin = true
            ))
            .unwrap(),
            &ok_fn(),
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
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
            let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
            let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
            let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
        assert!(out.contains("DATA_MUTATION : bool = false"), "got: {out}");
        assert!(out.contains("EXECUTE_GATED : bool = true"), "got: {out}");
    }

    #[test]
    fn expand_without_role_derives_any_for_read_verbs() {
        for verb in ["list", "detail", "search"] {
            let attr = parse_attr(quote!(description = "d", domain = "h", verb = #verb)).unwrap();
            let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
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
        let out = expand(&attr, &ok_fn()).unwrap().to_string();
        assert!(!out.contains("register_op"), "got: {out}");
    }

    #[test]
    fn expand_default_cli_emits_register_op_block() {
        let out = expand(&attr_ok(), &ok_fn()).unwrap().to_string();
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
        let awaits = |item: ItemFn| {
            expand(&attr_ok(), &item)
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
        let err = expand(&attr_ok(), &item).expect_err("expected parse error");
        assert!(err.to_string().contains("expected first param"));
    }

    #[test]
    fn expand_rejects_missing_return_type() {
        let item: ItemFn = parse_quote! {
            async fn host_info(args: A, ctx: &ToolCtx) { unimplemented!() }
        };
        let err = expand(&attr_ok(), &item).expect_err("expected parse error");
        assert!(err.to_string().contains("OutputTy"));
    }

    #[test]
    fn expand_wraps_an_infallible_output_in_ok() {
        let item: ItemFn = parse_quote! {
            fn host_info(args: A, ctx: &ToolCtx) -> O { unimplemented!() }
        };
        let out = expand(&attr_ok(), &item).unwrap().to_string();
        assert!(out.contains("type Output = O"), "got: {out}");
        assert!(
            out.contains(":: core :: result :: Result :: Ok (host_info (args , ctx))"),
            "got: {out}"
        );
    }

    #[test]
    fn expand_destructured_args_bind_a_named_param() {
        let item: ItemFn = parse_quote! {
            fn host_info(A { id }: A, ctx: &ToolCtx) -> anyhow::Result<O> { unimplemented!() }
        };
        let out = expand(&attr_ok(), &item).unwrap().to_string();
        assert!(out.contains("__orca_args : A"), "got: {out}");
        assert!(out.contains("host_info (__orca_args , ctx)"), "got: {out}");
    }

    #[test]
    fn expand_underscored_args_param_uses_discarded_binding() {
        let item: ItemFn = parse_quote! {
            async fn host_info(_args: A, ctx: &ToolCtx) -> anyhow::Result<O> {
                let _ = ctx;
                unimplemented!()
            }
        };
        let out = expand(&attr_ok(), &item).unwrap().to_string();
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
        let out = expand(&attr_ok(), &item).unwrap().to_string();
        assert!(out.contains("HostInfo"));
    }

    #[test]
    fn expand_to_tokens_ok_returns_expansion() {
        let ts = expand_to_tokens(&attr_ok(), &ok_fn()).to_string();
        assert!(ts.contains("HostInfo"));
    }

    #[test]
    fn expand_to_tokens_err_returns_compile_error() {
        let item: ItemFn = parse_quote! {
            async fn host_info() -> anyhow::Result<O> { unimplemented!() }
        };
        let ts = expand_to_tokens(&attr_ok(), &item).to_string();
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
        let out = expand(&attr_ok(), &item).unwrap().to_string();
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
        let Err(err) = expand(&attr_ok(), &item) else {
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
        let out = expand(&attr, &item).unwrap().to_string();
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
