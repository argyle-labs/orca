use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{ToTokens, format_ident, quote};
use syn::parse::{Parse, ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::token::Comma;
use syn::{
    Attribute, Expr, FnArg, GenericArgument, Ident, ItemTrait, LitStr, Meta, Pat, PatIdent,
    PathArguments, ReturnType, TraitItem, TraitItemFn, Type, parse2,
};

struct SeamAttr {
    entries: Entries,
    scope: Option<Expr>,
    software: bool,
    before: Option<Expr>,
    reply: Option<Expr>,
    failed: Option<Expr>,
    state: Vec<StateField>,
    register_err: Option<Expr>,
    map_err: Option<Expr>,
    path: TokenStream2,
    gate: TokenStream2,
    doc: SeamDocAttr,
}

#[derive(Default)]
struct SeamDocAttr {
    description: Option<Expr>,
    version: Option<Expr>,
    feeds: Option<Expr>,
}

enum Entries {
    Single(Box<Binding>),
    Bound(Vec<Binding>),
    Built(Expr),
    Extends(Expr, Ident),
}

impl Entries {
    fn bindings(&self) -> &[Binding] {
        match self {
            Self::Single(binding) => std::slice::from_ref(binding.as_ref()),
            Self::Bound(bindings) => bindings,
            Self::Built(_) | Self::Extends(..) => &[],
        }
    }
}

struct Binding {
    domain: Expr,
    register: Expr,
    deregister: Expr,
    feeds: Option<Expr>,
    types: Vec<(Ident, Type)>,
}

enum BindArg {
    Expr(Ident, Expr),
    Type(Ident, Type),
}

impl Parse for BindArg {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let key: Ident = input.parse()?;
        input.parse::<syn::Token![=]>()?;
        if key == "domain" || key == "register" || key == "deregister" || key == "feeds" {
            Ok(Self::Expr(key, input.parse()?))
        } else {
            Ok(Self::Type(key, input.parse()?))
        }
    }
}

fn parse_binding(list: &syn::MetaList) -> syn::Result<Binding> {
    let (mut domain, mut register, mut deregister, mut feeds) = (None, None, None, None);
    let mut types = Vec::new();
    for arg in list.parse_args_with(Punctuated::<BindArg, Comma>::parse_terminated)? {
        match arg {
            BindArg::Expr(key, value) if key == "domain" => domain = Some(value),
            BindArg::Expr(key, value) if key == "register" => register = Some(value),
            BindArg::Expr(key, value) if key == "feeds" => feeds = Some(value),
            BindArg::Expr(_, value) => deregister = Some(value),
            BindArg::Type(key, ty) => types.push((key, ty)),
        }
    }
    Ok(Binding {
        domain: required(domain, "domain")?,
        register: required(register, "register")?,
        deregister: required(deregister, "deregister")?,
        feeds,
        types,
    })
}

fn required(value: Option<Expr>, key: &str) -> syn::Result<Expr> {
    value.ok_or_else(|| {
        syn::Error::new(
            Span::call_site(),
            format!("#[orca::seam] needs `{key} = ...`"),
        )
    })
}

struct StateField {
    ident: Ident,
    ty: Type,
    init: Expr,
}

impl Parse for StateField {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let ident = input.parse()?;
        input.parse::<syn::Token![:]>()?;
        let ty = input.parse()?;
        input.parse::<syn::Token![=]>()?;
        let init = input.parse()?;
        Ok(Self { ident, ty, init })
    }
}

impl StateField {
    fn init_from(&self, binding: &TokenStream2) -> TokenStream2 {
        if let Expr::Try(fallible) = &self.init {
            let init = &fallible.expr;
            return quote!(#init(#binding)?);
        }
        let init = &self.init;
        quote!(#init(#binding))
    }
}

impl SeamAttr {
    fn hooks(&self) -> syn::Result<TokenStream2> {
        let path = &self.path;
        match (&self.before, &self.reply) {
            (Some(before), Some(reply)) => {
                let failed = self
                    .failed
                    .as_ref()
                    .map_or_else(|| quote!(|_| {}), |f| quote!(#f));
                Ok(quote!(#path::WireHooks { before: #before, reply: #reply, failed: #failed }))
            }
            (None, None) => self.failed.as_ref().map_or_else(
                || Ok(quote!(#path::WireHooks::NONE)),
                |failed| {
                    Err(syn::Error::new_spanned(
                        failed,
                        "#[orca::seam] takes failed only with before and reply",
                    ))
                },
            ),
            (Some(hook), None) | (None, Some(hook)) => Err(syn::Error::new_spanned(
                hook,
                "#[orca::seam] takes before and reply together",
            )),
        }
    }

    const fn is_bound(&self) -> bool {
        matches!(self.entries, Entries::Bound(_))
    }

    fn call_domain(&self) -> TokenStream2 {
        match &self.entries {
            Entries::Single(binding) => {
                let domain = &binding.domain;
                quote!(#domain)
            }
            Entries::Built(domain) | Entries::Extends(domain, _) => quote!(#domain),
            Entries::Bound(_) => quote!(self.domain),
        }
    }

    fn when_software(&self, tokens: TokenStream2) -> TokenStream2 {
        if self.software { tokens } else { quote!() }
    }

    fn registered_err(&self) -> Option<TokenStream2> {
        self.register_err.as_ref().map(|e| quote!(.map_err(#e)))
    }

    fn link_fn(&self) -> TokenStream2 {
        if matches!(self.entries, Entries::Built(_) | Entries::Extends(..)) {
            return quote!();
        }
        let domains = self.entries.bindings().iter().map(|b| &b.domain);
        let gate = &self.gate;
        quote! {
            #gate
            #[must_use]
            #[inline(never)]
            pub fn link() -> &'static [&'static str] {
                &[#(#domains),*]
            }
        }
    }

    fn build_fn(&self, seam: &ItemTrait, parts: &SeamParts) -> TokenStream2 {
        if !matches!(self.entries, Entries::Built(_)) {
            return quote!();
        }
        let (path, gate, proxy, seam_ident) = (&self.path, &self.gate, &parts.proxy, &seam.ident);
        let state_inits = self.state.iter().map(|f| {
            let (ident, init) = (&f.ident, f.init_from(&quote!(binding)));
            quote!(#ident: #init,)
        });
        quote! {
            #gate
            pub fn proxy(
                binding: &#path::SeamBinding<'_>,
            ) -> #path::Result<#path::Arc<dyn #seam_ident>> {
                Ok(#path::Arc::new(#proxy {
                    name: binding.def.name.clone(),
                    #(#state_inits)*
                    invoke: #path::Arc::clone(&binding.invoke),
                }))
            }
        }
    }

    fn submits(&self, parts: &SeamParts) -> syn::Result<Vec<TokenStream2>> {
        let path = &self.path;
        let gate = &self.gate;
        let scoped = self
            .scope
            .as_ref()
            .map(|s| quote!(.scoped(#path::NameScope::#s)));
        self.entries
            .bindings()
            .iter()
            .map(|binding| {
                let domain_entry = self.domain_entry(binding, parts)?;
                let submit = crate::emit_inventory_submit(
                    &quote!(#path::inventory),
                    &quote!(#domain_entry #scoped),
                );
                Ok(quote! {
                    #gate
                    #submit
                })
            })
            .collect()
    }

    fn domain_entry(&self, binding: &Binding, parts: &SeamParts) -> syn::Result<TokenStream2> {
        let Binding {
            domain, deregister, ..
        } = binding;
        let path = &self.path;
        if self.is_bound() {
            return self.bound_entry(binding, parts);
        }
        if !self.software && self.state.is_empty() {
            return Ok(quote!(#path::SeamDomain::by_name(#domain, register_from_def, #deregister)));
        }
        let software_binding = self.when_software(quote!(binding.software,));
        let state_inits = self.state.iter().map(|f| f.init_from(&quote!(&binding)));
        Ok(quote!(#path::SeamDomain::bound(
            #domain,
            |binding: #path::SeamBinding<'_>| {
                register_from_def(
                    #software_binding
                    binding.def.name.clone(),
                    #(#state_inits,)*
                    binding.invoke,
                )
            },
            #deregister,
        )))
    }

    fn bound_entry(&self, binding: &Binding, parts: &SeamParts) -> syn::Result<TokenStream2> {
        let Binding {
            domain,
            register,
            deregister,
            types,
            ..
        } = binding;
        let bound_types = parts
            .assoc
            .iter()
            .map(|(ident, _)| {
                types
                    .iter()
                    .find(|(key, _)| key == ident)
                    .map(|(_, ty)| ty)
                    .ok_or_else(|| {
                        syn::Error::new_spanned(ident, "bind(...) must name every associated type")
                    })
            })
            .collect::<syn::Result<Vec<_>>>()?;
        let state_inits = self.state.iter().map(|f| {
            let (ident, init) = (&f.ident, f.init_from(&quote!(&binding)));
            quote!(#ident: #init,)
        });
        let software_binding = self.when_software(quote!(binding.software,));
        let registered_err = self.registered_err();
        let proxy = &parts.proxy;
        let path = &self.path;
        Ok(quote!(#path::SeamDomain::bound(
            #domain,
            |binding: #path::SeamBinding<'_>| {
                #path::RegisterOutcome::into_result(#register(
                    #software_binding
                    #path::Arc::new(#proxy::<#(#bound_types),*> {
                        name: binding.def.name.clone(),
                        domain: #domain,
                        #(#state_inits)*
                        invoke: binding.invoke,
                        wire: #path::PhantomData,
                    }),
                )#registered_err)
            },
            #deregister,
        )))
    }

    fn register_fn(&self, parts: &SeamParts) -> TokenStream2 {
        let Entries::Single(binding) = &self.entries else {
            return quote!();
        };
        let register = &binding.register;
        let software_param = self.when_software(quote!(software: &str,));
        let software_arg = self.when_software(quote!(software,));
        let registered_err = self.registered_err();
        let state_params = self.state.iter().map(|f| {
            let (ident, ty) = (&f.ident, &f.ty);
            quote!(#ident: #ty,)
        });
        let state_idents = self.state.iter().map(|f| &f.ident);
        let proxy = &parts.proxy;
        let (path, gate) = (&self.path, &self.gate);
        quote! {
            #gate
            pub fn register_from_def(
                #software_param
                name: String,
                #(#state_params)*
                invoke: #path::InvokeThunk,
            ) -> #path::Result<()> {
                #path::RegisterOutcome::into_result(#register(
                    #software_arg
                    #path::Arc::new(#proxy { name, #(#state_idents,)* invoke }),
                )#registered_err)
            }
        }
    }

    fn doc_submits(&self, seam: &Ident, ops: &Ident, docs: &[OpDoc]) -> Vec<TokenStream2> {
        let (path, gate) = (&self.path, &self.gate);
        let name = LitStr::new(&seam.to_string(), seam.span());
        let description = self
            .doc
            .description
            .as_ref()
            .map_or_else(|| quote!(""), |d| quote!(#d));
        let version = self
            .doc
            .version
            .as_ref()
            .map_or_else(|| quote!(#path::DEFAULT_SEAM_VERSION), |v| quote!(#v));
        let feeds_of = |feeds: Option<&Expr>| {
            feeds
                .or(self.doc.feeds.as_ref())
                .map_or_else(|| quote!(""), |f| quote!(#f))
        };
        let targets: Vec<(&Expr, Binds<'_>, TokenStream2)> = match &self.entries {
            Entries::Single(binding) => {
                vec![(&binding.domain, &[], feeds_of(binding.feeds.as_ref()))]
            }
            Entries::Built(domain) | Entries::Extends(domain, _) => {
                vec![(domain, &[], feeds_of(None))]
            }
            Entries::Bound(bindings) => bindings
                .iter()
                .map(|b| (&b.domain, b.types.as_slice(), feeds_of(b.feeds.as_ref())))
                .collect(),
        };
        let bound = self.is_bound();
        targets
            .into_iter()
            .map(|(domain, types, feeds)| {
                let op_entries = docs.iter().map(|doc| op_doc_tokens(path, ops, doc, types));
                let ops_fn = if docs.is_empty() {
                    quote!(|_| Vec::new())
                } else {
                    quote!(|generator: &mut #path::schemars::SchemaGenerator| vec![#(#op_entries),*])
                };
                let submit = crate::emit_inventory_submit(
                    &quote!(#path::inventory),
                    &quote!(#path::SeamDoc {
                        name: #name,
                        domain: #domain,
                        bound: #bound,
                        description: #description,
                        version: #version,
                        feeds: #feeds,
                        ops: #ops_fn,
                    }),
                );
                quote! {
                    #gate
                    #submit
                }
            })
            .collect()
    }

    fn proxy_items(
        &self,
        seam: &ItemTrait,
        parts: &SeamParts,
        bodies: &[TokenStream2],
    ) -> TokenStream2 {
        let seam_ident = &seam.ident;
        let proxy = &parts.proxy;
        let async_attrs = seam.attrs.iter().filter(|a| is_boxing_attr(a));
        let state_idents = self.state.iter().map(|f| &f.ident);
        let state_tys = self.state.iter().map(|f| &f.ty);
        let assoc_idents: Vec<&Ident> = parts.assoc.iter().map(|(ident, _)| ident).collect();
        let assoc_bounds = parts.assoc.iter().map(|(_, bounds)| bounds);
        let (proxy_params, impl_params, assoc_impl) = if assoc_idents.is_empty() {
            (quote!(), quote!(), quote!())
        } else {
            (
                quote!(<#(#assoc_idents),*>),
                quote!(<#(#assoc_idents: #assoc_bounds),*>),
                quote!(#(type #assoc_idents = #assoc_idents;)*),
            )
        };
        let (path, gate) = (&self.path, &self.gate);
        if let Entries::Extends(_, host) = &self.entries {
            return quote! {
                #gate
                #(#async_attrs)*
                impl #seam_ident for #host {
                    #(#bodies)*
                }
            };
        }
        let bound_fields = if self.is_bound() {
            quote!(domain: &'static str, wire: #path::PhantomData<fn() -> (#(#assoc_idents,)*)>,)
        } else {
            quote!()
        };
        quote! {
            #gate
            struct #proxy #proxy_params {
                name: String,
                #(#state_idents: #state_tys,)*
                invoke: #path::InvokeThunk,
                #bound_fields
            }

            #gate
            #(#async_attrs)*
            impl #impl_params #seam_ident for #proxy #proxy_params {
                #assoc_impl
                #(#bodies)*
            }
        }
    }
}

struct SeamParts {
    proxy: Ident,
    assoc: Vec<(Ident, TokenStream2)>,
}

struct SeamCtx {
    domain: TokenStream2,
    ops: Ident,
    hooks: TokenStream2,
    path: TokenStream2,
    map_err: Option<Expr>,
    state: Vec<(Ident, Type)>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Naming {
    #[default]
    Unmarked,
    Name,
    Proxy,
}

#[derive(Default)]
enum Fallback {
    #[default]
    None,
    Default,
    Else(Box<Expr>),
}

#[derive(Default)]
struct MethodMarks {
    naming: Naming,
    op: Option<Expr>,
    named: bool,
    fallback: Fallback,
    guard: Option<Expr>,
    after: Option<Expr>,
    map_err: Option<Expr>,
    field: Option<Ident>,
    with: Option<Expr>,
    reply: Option<Type>,
    description: Option<Expr>,
}

impl MethodMarks {
    const fn proxies(&self) -> bool {
        matches!(self.naming, Naming::Proxy)
            || self.op.is_some()
            || self.named
            || !matches!(self.fallback, Fallback::None)
            || self.guard.is_some()
            || self.after.is_some()
            || self.map_err.is_some()
    }

    const fn conflict(&self) -> Option<&'static str> {
        let name = matches!(self.naming, Naming::Name);
        let local = self.field.is_some() || self.with.is_some();
        if (name || local) && self.proxies() {
            Some("#[orca(field)] and #[orca(with)] cannot be combined with a proxy mark")
        } else if self.with.is_some() && (name || self.field.is_some()) {
            Some("a seam method takes one of name, field or with")
        } else if name && self.field.is_some() {
            Some("a seam method takes name or field, not both")
        } else if self.guard.is_some() && self.map_err.is_some() {
            Some("a seam method takes guard or map_err, not both")
        } else {
            None
        }
    }
}

enum MethodMode {
    Name,
    Field(Ident),
    With(Box<Expr>),
    Proxied(Box<MethodMarks>),
    Inherited,
}

enum Shape {
    Async,
    Boxed,
    Blocking,
}

struct ProxiedMethod {
    tokens: TokenStream2,
    op_const: TokenStream2,
    doc: Option<OpDoc>,
}

type Binds<'a> = &'a [(Ident, Type)];

struct ProxiedSeam {
    bodies: Vec<TokenStream2>,
    op_consts: Vec<TokenStream2>,
    docs: Vec<OpDoc>,
}

struct OpDoc {
    op_name: Ident,
    description: Option<Expr>,
    args: Vec<(LitStr, Type)>,
    single: bool,
    output: Option<Type>,
    error: String,
}

#[must_use]
fn is_boxing_attr(attr: &Attribute) -> bool {
    let last = attr.path().segments.last();
    last.is_some_and(|s| s.ident == "async_trait")
        || (last.is_some_and(|s| s.ident == "seam") && matches!(attr.meta, Meta::Path(_)))
}

fn take_boxed(attr: TokenStream2) -> syn::Result<(bool, TokenStream2)> {
    let metas = Punctuated::<Meta, Comma>::parse_terminated.parse2(attr)?;
    let (boxed, rest): (Vec<Meta>, Vec<Meta>) = metas
        .into_iter()
        .partition(|m| matches!(m, Meta::Path(p) if p.is_ident("boxed")));
    Ok((!boxed.is_empty(), quote!(#(#rest),*)))
}

#[must_use]
pub fn expand(attr: TokenStream2, item: TokenStream2) -> TokenStream2 {
    expand_seam(attr, item).unwrap_or_else(|e| e.to_compile_error())
}

fn expand_seam(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let (boxed, attr) = take_boxed(attr)?;
    let attr = parse_seam_attr(attr)?;
    let mut seam: ItemTrait = parse2(item)?;
    if boxed {
        let macros = crate::macros_path();
        seam.attrs.push(syn::parse_quote!(#[#macros::seam]));
    }
    if !seam.generics.params.is_empty() || seam.generics.where_clause.is_some() {
        return Err(syn::Error::new_spanned(
            &seam.generics,
            "#[orca::seam] supports associated types, not generic parameters",
        ));
    }
    let parts = SeamParts {
        proxy: format_ident!("{}Proxy", seam.ident),
        assoc: associated_types(&seam),
    };
    if !parts.assoc.is_empty() && !attr.is_bound() {
        return Err(syn::Error::new(
            Span::call_site(),
            "a seam with associated types registers through bind(...)",
        ));
    }
    let ctx = SeamCtx {
        domain: attr.call_domain(),
        ops: format_ident!("{}Seam", crate::base_name(&seam.ident.to_string())),
        hooks: attr.hooks()?,
        path: attr.path.clone(),
        map_err: attr.map_err.clone(),
        state: attr
            .state
            .iter()
            .map(|f| (f.ident.clone(), f.ty.clone()))
            .collect(),
    };
    let ProxiedSeam {
        bodies,
        op_consts,
        docs,
    } = proxy_methods(&ctx, &mut seam)?;
    let doc_submits = attr.doc_submits(&seam.ident, &ctx.ops, &docs);
    let vis = &seam.vis;
    let ops = &ctx.ops;
    let link = attr.link_fn();
    let build = attr.build_fn(&seam, &parts);
    let proxy_items = attr.proxy_items(&seam, &parts, &bodies);
    let register_fn = attr.register_fn(&parts);
    let submits = attr.submits(&parts)?;
    Ok(quote! {
        #seam

        #[derive(Debug, Clone, Copy)]
        #vis struct #ops;

        impl #ops {
            #(#op_consts)*
            #link
            #build
        }


        #proxy_items

        #register_fn

        #(#submits)*

        #(#doc_submits)*
    })
}

fn associated_types(seam: &ItemTrait) -> Vec<(Ident, TokenStream2)> {
    seam.items
        .iter()
        .filter_map(|item| {
            if let TraitItem::Type(ty) = item {
                let bounds = &ty.bounds;
                Some((ty.ident.clone(), quote!(#bounds)))
            } else {
                None
            }
        })
        .collect()
}

fn proxy_methods(ctx: &SeamCtx, seam: &mut ItemTrait) -> syn::Result<ProxiedSeam> {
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
            let mode = take_mode(ctx, f)?;
            let keys = take_arg_keys(f)?;
            proxy_method(ctx, f, mode, &keys)
        })
        .collect::<syn::Result<Vec<_>>>()?;
    let mut seam = ProxiedSeam {
        bodies: Vec::new(),
        op_consts: Vec::new(),
        docs: Vec::new(),
    };
    for method in methods.into_iter().flatten() {
        seam.bodies.push(method.tokens);
        seam.op_consts.push(method.op_const);
        seam.docs.extend(method.doc);
    }
    Ok(seam)
}

fn parse_seam_attr(attr: TokenStream2) -> syn::Result<SeamAttr> {
    let metas = Punctuated::<Meta, Comma>::parse_terminated.parse2(attr)?;
    let (mut domain, mut register, mut deregister, mut scope) = (None, None, None, None);
    let (mut before, mut reply, mut failed, mut register_err) = (None, None, None, None);
    let (mut path, mut feature, mut host, mut map_err) = (None, None, None, None);
    let mut state = Vec::new();
    let mut binds = Vec::new();
    let mut software = false;
    let mut doc = SeamDocAttr::default();
    for meta in metas {
        match meta {
            Meta::Path(p) if p.is_ident("software") => software = true,
            Meta::NameValue(nv) if nv.path.is_ident("domain") => domain = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("register") => register = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("deregister") => deregister = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("scope") => scope = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("before") => before = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("reply") => reply = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("failed") => failed = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("register_err") => {
                register_err = Some(nv.value);
            }
            Meta::NameValue(nv) if nv.path.is_ident("path") => path = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("feature") => feature = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("proxy") => {
                host = Some(state_name(&nv.value)?);
            }
            Meta::NameValue(nv) if nv.path.is_ident("map_err") => map_err = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("description") => {
                doc.description = Some(nv.value);
            }
            Meta::NameValue(nv) if nv.path.is_ident("version") => doc.version = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("feeds") => doc.feeds = Some(nv.value),
            Meta::List(list) if list.path.is_ident("bind") => binds.push(parse_binding(&list)?),
            Meta::List(list) if list.path.is_ident("state") => {
                state.extend(
                    list.parse_args_with(Punctuated::<StateField, Comma>::parse_terminated)?,
                );
            }
            other @ (Meta::Path(_) | Meta::List(_) | Meta::NameValue(_)) => {
                return Err(syn::Error::new_spanned(
                    other,
                    "#[orca::seam] takes domain, register, deregister, bind, scope, software, before, reply, failed, state, register_err, path, feature, proxy, map_err, description, version and feeds",
                ));
            }
        }
    }
    let entries = if binds.is_empty() {
        single_entries(required(domain, "domain")?, register, deregister, host)?
    } else if domain.is_some() || register.is_some() || deregister.is_some() || host.is_some() {
        return Err(syn::Error::new(
            Span::call_site(),
            "#[orca::seam] takes bind(...) or domain/register/deregister/proxy, not both",
        ));
    } else {
        Entries::Bound(binds)
    };
    let gate = match (&path, feature) {
        (_, Some(feature)) => quote!(#[cfg(feature = #feature)]),
        (None, None) => quote!(#[cfg(feature = "in-process")]),
        (Some(_), None) => quote!(),
    };
    Ok(SeamAttr {
        entries,
        scope,
        software,
        before,
        reply,
        failed,
        state,
        register_err,
        map_err,
        path: path.map_or_else(crate::seam_home, |path| quote!(#path)),
        gate,
        doc,
    })
}

fn single_entries(
    domain: Expr,
    register: Option<Expr>,
    deregister: Option<Expr>,
    host: Option<Ident>,
) -> syn::Result<Entries> {
    match (register, deregister, host) {
        (Some(register), Some(deregister), None) => Ok(Entries::Single(Box::new(Binding {
            domain,
            register,
            deregister,
            feeds: None,
            types: Vec::new(),
        }))),
        (None, None, None) => Ok(Entries::Built(domain)),
        (None, None, Some(host)) => Ok(Entries::Extends(domain, host)),
        _ => Err(syn::Error::new(
            Span::call_site(),
            "#[orca::seam] takes register and deregister together, or proxy = ... without them",
        )),
    }
}

fn take_seam_marks(attrs: &mut Vec<Attribute>) -> syn::Result<Vec<Meta>> {
    let (marks, rest): (Vec<Attribute>, Vec<Attribute>) = std::mem::take(attrs)
        .into_iter()
        .partition(|a| a.path().is_ident("orca"));
    *attrs = rest;
    let mut metas = Vec::new();
    for mark in marks {
        metas.extend(mark.parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)?);
    }
    Ok(metas)
}

fn marked_twice(meta: &Meta) -> syn::Error {
    syn::Error::new_spanned(meta, "a seam method sets each #[orca::seam] mark once")
}

fn set_once<T>(slot: &mut Option<T>, value: T, meta: &Meta) -> syn::Result<()> {
    if slot.replace(value).is_some() {
        return Err(marked_twice(meta));
    }
    Ok(())
}

fn set_flag(flag: &mut bool, meta: &Meta) -> syn::Result<()> {
    if std::mem::replace(flag, true) {
        return Err(marked_twice(meta));
    }
    Ok(())
}

fn set_naming(slot: &mut Naming, value: Naming, meta: &Meta) -> syn::Result<()> {
    if std::mem::replace(slot, value) != Naming::Unmarked {
        return Err(marked_twice(meta));
    }
    Ok(())
}

fn set_fallback(slot: &mut Fallback, value: Fallback, meta: &Meta) -> syn::Result<()> {
    if !matches!(std::mem::replace(slot, value), Fallback::None) {
        return Err(marked_twice(meta));
    }
    Ok(())
}

fn state_name(value: &Expr) -> syn::Result<Ident> {
    if let Expr::Path(path) = value
        && let Some(ident) = path.path.get_ident()
    {
        return Ok(ident.clone());
    }
    Err(syn::Error::new_spanned(value, "field takes a state name"))
}

fn apply_mark(marks: &mut MethodMarks, meta: &Meta) -> syn::Result<()> {
    match meta {
        Meta::Path(p) if p.is_ident("proxy") => set_naming(&mut marks.naming, Naming::Proxy, meta),
        Meta::Path(p) if p.is_ident("named") => set_flag(&mut marks.named, meta),
        Meta::Path(p) if p.is_ident("or_default") => {
            set_fallback(&mut marks.fallback, Fallback::Default, meta)
        }
        Meta::NameValue(nv) if nv.path.is_ident("or_else") => set_fallback(
            &mut marks.fallback,
            Fallback::Else(Box::new(nv.value.clone())),
            meta,
        ),
        Meta::NameValue(nv) if nv.path.is_ident("op") => {
            set_once(&mut marks.op, nv.value.clone(), meta)
        }
        Meta::NameValue(nv) if nv.path.is_ident("guard") => {
            set_once(&mut marks.guard, nv.value.clone(), meta)
        }
        Meta::NameValue(nv) if nv.path.is_ident("after") => {
            set_once(&mut marks.after, nv.value.clone(), meta)
        }
        Meta::NameValue(nv) if nv.path.is_ident("map_err") => {
            set_once(&mut marks.map_err, nv.value.clone(), meta)
        }
        Meta::NameValue(nv) if nv.path.is_ident("field") => {
            set_once(&mut marks.field, state_name(&nv.value)?, meta)
        }
        Meta::NameValue(nv) if nv.path.is_ident("with") => {
            set_once(&mut marks.with, nv.value.clone(), meta)
        }
        Meta::NameValue(nv) if nv.path.is_ident("reply") => {
            set_once(&mut marks.reply, parse2(nv.value.to_token_stream())?, meta)
        }
        Meta::NameValue(nv) if nv.path.is_ident("description") => {
            set_once(&mut marks.description, nv.value.clone(), meta)
        }
        Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => Err(syn::Error::new_spanned(
            meta,
            "a seam method takes field, with, proxy, op, named, or_default, or_else, guard, after, map_err, reply or description; `fn name(&self) -> &str` and getters named after a state field are inferred",
        )),
    }
}

fn take_mode(ctx: &SeamCtx, f: &mut TraitItemFn) -> syn::Result<MethodMode> {
    let mut marks = MethodMarks::default();
    for meta in take_seam_marks(&mut f.attrs)? {
        apply_mark(&mut marks, &meta)?;
    }
    if marks.naming == Naming::Unmarked
        && !marks.proxies()
        && marks.field.is_none()
        && marks.with.is_none()
        && is_getter(&f.sig)
    {
        if f.sig.ident == "name" && returns(&f.sig, &syn::parse_quote!(&str)) {
            marks.naming = Naming::Name;
        } else if let Some((field, _)) = ctx
            .state
            .iter()
            .find(|(field, ty)| f.sig.ident == *field && returns_field(&f.sig, ty))
        {
            marks.field = Some(field.clone());
        }
    }
    if let Some(reason) = marks.conflict() {
        return Err(syn::Error::new_spanned(&f.sig, reason));
    }
    if let Some(field) = marks.field.take() {
        return Ok(MethodMode::Field(field));
    }
    if let Some(with) = marks.with.take() {
        return Ok(MethodMode::With(Box::new(with)));
    }
    Ok(if marks.naming == Naming::Name {
        MethodMode::Name
    } else if f.default.is_some() && !marks.proxies() {
        MethodMode::Inherited
    } else {
        MethodMode::Proxied(Box::new(marks))
    })
}

fn is_getter(sig: &syn::Signature) -> bool {
    sig.asyncness.is_none()
        && sig.generics.params.is_empty()
        && sig.inputs.len() == 1
        && matches!(sig.inputs.first(), Some(FnArg::Receiver(r)) if r.reference.is_some() && r.mutability.is_none())
}

fn returns(sig: &syn::Signature, ty: &Type) -> bool {
    matches!(&sig.output, ReturnType::Type(_, out) if same_type(out, ty))
}

fn same_type(a: &Type, b: &Type) -> bool {
    a.to_token_stream().to_string() == b.to_token_stream().to_string()
}

fn returns_field(sig: &syn::Signature, field: &Type) -> bool {
    let ReturnType::Type(_, out) = &sig.output else {
        return false;
    };
    let Type::Reference(borrowed) = &**out else {
        return same_type(out, field);
    };
    let inner = &*borrowed.elem;
    let owned: Option<Type> = if let Type::Path(p) = inner
        && p.path.is_ident("str")
    {
        Some(syn::parse_quote!(String))
    } else if let Type::Slice(slice) = inner {
        let elem = &slice.elem;
        Some(syn::parse_quote!(Vec<#elem>))
    } else {
        None
    };
    same_type(inner, field) || owned.is_some_and(|owned| same_type(&owned, field))
}

fn take_arg_keys(f: &mut TraitItemFn) -> syn::Result<Vec<Option<LitStr>>> {
    let mut keys = Vec::new();
    for input in &mut f.sig.inputs {
        let FnArg::Typed(typed) = input else {
            continue;
        };
        let mut rename = None;
        let mut skip = false;
        for meta in take_seam_marks(&mut typed.attrs)? {
            match &meta {
                Meta::Path(p) if p.is_ident("skip") => set_flag(&mut skip, &meta)?,
                Meta::NameValue(nv) if nv.path.is_ident("rename") => {
                    let Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(key),
                        ..
                    }) = &nv.value
                    else {
                        return Err(syn::Error::new_spanned(
                            &nv.value,
                            "rename takes a string literal",
                        ));
                    };
                    set_once(&mut rename, key.clone(), &meta)?;
                }
                Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => {
                    return Err(syn::Error::new_spanned(
                        &meta,
                        "a seam argument takes #[orca(rename = \"...\")] or #[orca(skip)]",
                    ));
                }
            }
        }
        if skip {
            if let Some(key) = rename {
                return Err(syn::Error::new_spanned(
                    key,
                    "a seam argument takes rename or skip, not both",
                ));
            }
            keys.push(None);
            continue;
        }
        let key = if let Some(key) = rename {
            key
        } else {
            let Pat::Ident(pat) = &*typed.pat else {
                return Err(syn::Error::new_spanned(
                    &typed.pat,
                    "a seam argument needs a plain name or #[orca(rename = \"...\")]",
                ));
            };
            LitStr::new(&camel_case(&pat.ident.to_string()), Span::call_site())
        };
        keys.push(Some(key));
    }
    Ok(keys)
}

fn numbered_args(sig: &mut syn::Signature, keys: &[Option<LitStr>]) -> (Vec<Ident>, Vec<LitStr>) {
    sig.inputs
        .iter_mut()
        .filter_map(|input| {
            if let FnArg::Typed(typed) = input {
                Some(typed)
            } else {
                None
            }
        })
        .zip(keys)
        .enumerate()
        .filter_map(|(i, (typed, key))| {
            let Some(key) = key else {
                *typed.pat = Pat::Wild(syn::PatWild {
                    attrs: Vec::new(),
                    underscore_token: syn::Token![_](Span::call_site()),
                });
                return None;
            };
            let ident = format_ident!("arg{i}");
            *typed.pat = Pat::Ident(PatIdent {
                attrs: Vec::new(),
                by_ref: None,
                mutability: None,
                ident: ident.clone(),
                subpat: None,
            });
            Some((ident, key.clone()))
        })
        .unzip()
}

fn camel_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = false;
    for c in name.trim_start_matches('_').chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn last_segment(ty: &Type) -> Option<&syn::PathSegment> {
    if let Type::Path(path) = ty {
        path.path.segments.last()
    } else {
        None
    }
}

fn type_args(segment: &syn::PathSegment) -> Vec<&Type> {
    let PathArguments::AngleBracketed(generics) = &segment.arguments else {
        return Vec::new();
    };
    generics
        .args
        .iter()
        .filter_map(|arg| {
            if let GenericArgument::Type(ty) = arg {
                Some(ty)
            } else {
                None
            }
        })
        .collect()
}

fn is_unit(ty: &Type) -> bool {
    matches!(ty, Type::Tuple(tuple) if tuple.elems.is_empty())
}

fn reply_shape(sig: &syn::Signature) -> (Shape, Option<Type>) {
    let output = match &sig.output {
        ReturnType::Default => None,
        ReturnType::Type(_, ty) => Some((**ty).clone()),
    };
    if sig.asyncness.is_some() {
        return (Shape::Async, output);
    }
    let boxed = output.as_ref().and_then(|ty| {
        last_segment(ty)
            .filter(|s| s.ident == "BoxFuture")
            .and_then(|s| type_args(s).pop().cloned())
    });
    boxed.map_or((Shape::Blocking, output), |inner| {
        (Shape::Boxed, Some(inner))
    })
}

enum UnitReply {
    No,
    Bare,
    Fallible,
}

fn unit_reply(value: Option<&Type>) -> UnitReply {
    let Some(ty) = value else {
        return UnitReply::Bare;
    };
    if is_unit(ty) {
        return UnitReply::Bare;
    }
    let fallible_unit = last_segment(ty)
        .filter(|s| s.ident == "Result")
        .is_some_and(|s| type_args(s).first().is_some_and(|ok| is_unit(ok)));
    if fallible_unit {
        UnitReply::Fallible
    } else {
        UnitReply::No
    }
}

fn op_name(sig: &syn::Signature) -> Ident {
    format_ident!("{}", sig.ident.to_string().to_uppercase())
}

fn proxy_method(
    ctx: &SeamCtx,
    f: &TraitItemFn,
    mode: MethodMode,
    keys: &[Option<LitStr>],
) -> syn::Result<Option<ProxiedMethod>> {
    let mut sig = f.sig.clone();
    match mode {
        MethodMode::Inherited => Ok(None),
        MethodMode::With(with) => {
            let (idents, _) = numbered_args(&mut sig, keys);
            Ok(Some(ProxiedMethod {
                tokens: quote!(#sig { #with(self, #(#idents),*) }),
                op_const: quote!(),
                doc: None,
            }))
        }
        MethodMode::Name => Ok(Some(ProxiedMethod {
            tokens: quote!(#sig { &self.name }),
            op_const: quote!(),
            doc: None,
        })),
        MethodMode::Field(field) => Ok(Some(field_method(&sig, &field))),
        MethodMode::Proxied(marks) => proxied_method(ctx, sig, &marks, keys).map(Some),
    }
}

fn field_method(sig: &syn::Signature, field: &Ident) -> ProxiedMethod {
    let body = if matches!(&sig.output, ReturnType::Type(_, ty) if matches!(**ty, Type::Reference(_)))
    {
        quote!(&self.#field)
    } else {
        quote!(self.#field.clone())
    };
    let op_name = op_name(sig);
    let op_value = LitStr::new(&sig.ident.to_string(), Span::call_site());
    ProxiedMethod {
        tokens: quote!(#sig { #body }),
        op_const: quote!(pub const #op_name: &'static str = #op_value;),
        doc: None,
    }
}

fn proxied_method(
    ctx: &SeamCtx,
    mut sig: syn::Signature,
    marks: &MethodMarks,
    keys: &[Option<LitStr>],
) -> syn::Result<ProxiedMethod> {
    if sig
        .generics
        .params
        .iter()
        .any(|p| !matches!(p, syn::GenericParam::Lifetime(_)))
    {
        return Err(syn::Error::new_spanned(
            &sig.generics,
            "a proxied seam method takes lifetime parameters only",
        ));
    }
    let op_name = op_name(&sig);
    let op_value = marks.op.clone().unwrap_or_else(|| {
        let lit = LitStr::new(&sig.ident.to_string(), Span::call_site());
        syn::parse_quote!(#lit)
    });
    let op_const = quote!(pub const #op_name: &'static str = #op_value;);
    let arg_types = wire_arg_types(&sig, keys);
    let (idents, keys) = numbered_args(&mut sig, keys);
    let (shape, value) = reply_shape(&sig);
    let unit = unit_reply(value.as_ref());
    let output = match unit {
        UnitReply::No => Some(wire_reply(&sig, marks, value.as_ref())?),
        UnitReply::Bare | UnitReply::Fallible => None,
    };
    let doc = OpDoc {
        op_name: op_name.clone(),
        description: marks.description.clone(),
        args: keys.iter().cloned().zip(arg_types).collect(),
        single: idents.len() == 1 && !marks.named,
        output: output.clone(),
        error: declared_error(value.as_ref()),
    };
    let SeamCtx {
        domain,
        ops,
        hooks,
        path,
        ..
    } = ctx;
    let decoded = output
        .as_ref()
        .map_or_else(|| quote!(#path::EmptyReply), |reply| quote!(#reply));
    let error = error_type(ctx, marks, value.as_ref());
    let caller = match shape {
        Shape::Blocking => quote!(#path::call_backend_blocking),
        Shape::Async | Shape::Boxed => quote!(#path::call_backend),
    };
    let encoded = encoded_args(path, marks.named, &idents, &keys);
    let call = quote!(#caller::<#decoded, _, #error>(
        &self.invoke,
        #path::BackendTarget {
            domain: #domain,
            name: self.name.clone(),
            op: #ops::#op_name,
        },
        #encoded,
        #hooks,
    ));
    let guard = marks.guard.as_ref().map(|g| quote!(#g(#(&#idents),*)));
    let tail = reply_tail(ctx, marks, &unit, &idents);
    let body = body_for(&shape, &call, guard.as_ref(), tail.as_ref());
    Ok(ProxiedMethod {
        tokens: quote!(#sig #body),
        op_const,
        doc: Some(doc),
    })
}

fn op_doc_tokens(
    path: &TokenStream2,
    ops: &Ident,
    doc: &OpDoc,
    types: &[(Ident, Type)],
) -> TokenStream2 {
    let schema = |ty: &Type| {
        let ty = substitute(ty.to_token_stream(), types);
        quote!(generator.subschema_for::<#ty>())
    };
    let args = match doc.args.as_slice() {
        [(_, ty)] if doc.single => schema(ty),
        args => {
            let fields = args.iter().map(|(key, ty)| {
                let field = schema(ty);
                quote!((#key, #field))
            });
            quote!(#path::named_arg_schema(vec![#(#fields),*]))
        }
    };
    let output = doc.output.as_ref().map_or_else(
        || quote!(None),
        |ty| {
            let field = schema(ty);
            quote!(Some(#field))
        },
    );
    let OpDoc { op_name, error, .. } = doc;
    let description = doc
        .description
        .as_ref()
        .map_or_else(|| quote!(""), |d| quote!(#d));
    quote!(#path::SeamOpDoc {
        name: #ops::#op_name,
        description: #description,
        args: #args,
        output: #output,
        error: #error,
    })
}

fn owned(ty: &Type) -> Type {
    if let Type::Reference(borrowed) = ty {
        owned(&borrowed.elem)
    } else {
        ty.clone()
    }
}

fn wire_arg_types(sig: &syn::Signature, keys: &[Option<LitStr>]) -> Vec<Type> {
    sig.inputs
        .iter()
        .filter_map(|input| match input {
            FnArg::Typed(typed) => Some(owned(&typed.ty)),
            FnArg::Receiver(_) => None,
        })
        .zip(keys)
        .filter_map(|(ty, key)| key.as_ref().map(|_| ty))
        .collect()
}

fn result_args(value: Option<&Type>) -> Option<Vec<&Type>> {
    value
        .and_then(last_segment)
        .filter(|s| s.ident == "Result")
        .map(type_args)
}

fn wire_reply(
    sig: &syn::Signature,
    marks: &MethodMarks,
    value: Option<&Type>,
) -> syn::Result<Type> {
    if let Some(reply) = &marks.reply {
        return Ok(reply.clone());
    }
    let ok = result_args(value).and_then(|args| args.first().copied().cloned());
    ok.or_else(|| value.cloned())
        .ok_or_else(|| syn::Error::new_spanned(sig, "a proxied seam method returns a value"))
}

fn declared_error(value: Option<&Type>) -> String {
    match result_args(value).as_deref() {
        Some([_, error]) => error.to_token_stream().to_string().replace(' ', ""),
        Some(_) => "anyhow::Error".to_owned(),
        None => String::new(),
    }
}

fn substitute(tokens: TokenStream2, types: &[(Ident, Type)]) -> TokenStream2 {
    use proc_macro2::TokenTree;
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut out = TokenStream2::new();
    let mut i = 0;
    while let Some(tree) = trees.get(i) {
        let assoc = match (tree, trees.get(i + 1), trees.get(i + 2), trees.get(i + 3)) {
            (
                TokenTree::Ident(this),
                Some(TokenTree::Punct(a)),
                Some(TokenTree::Punct(b)),
                Some(TokenTree::Ident(name)),
            ) if this == "Self" && a.as_char() == ':' && b.as_char() == ':' => {
                types.iter().find(|(key, _)| key == name).map(|(_, ty)| ty)
            }
            _ => None,
        };
        if let Some(ty) = assoc {
            ty.to_tokens(&mut out);
            i += 4;
            continue;
        }
        if let TokenTree::Group(group) = tree {
            let mut inner =
                proc_macro2::Group::new(group.delimiter(), substitute(group.stream(), types));
            inner.set_span(group.span());
            out.extend([TokenTree::Group(inner)]);
        } else {
            out.extend([tree.clone()]);
        }
        i += 1;
    }
    out
}

fn encoded_args(
    path: &TokenStream2,
    named: bool,
    idents: &[Ident],
    keys: &[LitStr],
) -> TokenStream2 {
    if let [one] = idents
        && !named
    {
        return quote!(#path::encode_arg(&#one));
    }
    quote!(#path::named_args([#((#keys, #path::encode_arg(&#idents))),*]))
}

fn error_type(ctx: &SeamCtx, marks: &MethodMarks, value: Option<&Type>) -> TokenStream2 {
    let path = &ctx.path;
    if marks.map_err.is_some() || ctx.map_err.is_some() {
        return quote!(#path::SeamCallError);
    }
    let result = value
        .and_then(last_segment)
        .filter(|s| s.ident == "Result")
        .map(type_args);
    match result.as_deref() {
        Some([_, error]) => quote!(#error),
        Some(_) => quote!(#path::anyhow::Error),
        None => quote!(#path::SeamCallError),
    }
}

fn reply_tail(
    ctx: &SeamCtx,
    marks: &MethodMarks,
    unit: &UnitReply,
    idents: &[Ident],
) -> Option<TokenStream2> {
    let path = &ctx.path;
    let bare = matches!(unit, UnitReply::Bare);
    let ignored = !matches!(unit, UnitReply::No);
    let mut tail = quote!(out);
    if let Some(map_err) = &marks.map_err {
        tail = if idents.is_empty() {
            quote!(#tail.map_err(#map_err))
        } else {
            quote!(#tail.map_err(|e| #map_err(e, #(&#idents),*)))
        };
    } else if let Some(map_err) = &ctx.map_err {
        tail = quote!(#tail.map_err(#map_err));
    }
    if ignored {
        tail = quote!(#tail.map(|_: #path::EmptyReply| ()));
    }
    if let Some(after) = &marks.after {
        tail = quote!(#after(#tail, &self.name, #(&#idents),*));
    }
    let fallback = match &marks.fallback {
        Fallback::Else(or_else) => Some(quote!(#or_else)),
        Fallback::Default => Some(quote!(#path::default_on_error)),
        Fallback::None if bare => Some(quote!(#path::default_on_error)),
        Fallback::None => None,
    };
    if let Some(fallback) = &fallback {
        tail = quote!(#tail.unwrap_or_else(#fallback));
    }
    let plain = !ignored
        && marks.after.is_none()
        && marks.map_err.is_none()
        && ctx.map_err.is_none()
        && fallback.is_none();

    (!plain).then_some(tail)
}

fn finish(raw: TokenStream2, tail: Option<&TokenStream2>) -> TokenStream2 {
    let Some(tail) = tail else {
        return raw;
    };
    quote!(
        let out = #raw;
        #tail
    )
}

fn body_for(
    shape: &Shape,
    call: &TokenStream2,
    guard: Option<&TokenStream2>,
    tail: Option<&TokenStream2>,
) -> TokenStream2 {
    let body = match shape {
        Shape::Blocking => finish(
            guard.map_or_else(|| quote!(#call), |g| quote!(#g.and_then(|()| #call))),
            tail,
        ),
        Shape::Async => finish(
            guard.map_or_else(
                || quote!(#call.await),
                |g| quote!(match #g { Ok(()) => #call.await, Err(e) => Err(e) }),
            ),
            tail,
        ),
        Shape::Boxed => boxed_body(call, guard, tail),
    };
    quote!({ #body })
}

fn boxed_body(
    call: &TokenStream2,
    guard: Option<&TokenStream2>,
    tail: Option<&TokenStream2>,
) -> TokenStream2 {
    let Some(guard) = guard else {
        if tail.is_none() {
            return quote!(#call);
        }
        let finished = finish(quote!(reply.await), tail);
        return quote!(
            let reply = #call;
            Box::pin(async move { #finished })
        );
    };
    let finished = finish(
        quote!(match guarded {
            Ok(()) => reply.await,
            Err(e) => Err(e),
        }),
        tail,
    );
    quote!(
        let guarded = #guard;
        let reply = #call;
        Box::pin(async move { #finished })
    )
}
