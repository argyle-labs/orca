use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::token::Comma;
use syn::{
    Attribute, Expr, FnArg, GenericArgument, Ident, ItemTrait, LitStr, Meta, Pat, PatIdent,
    PathArguments, ReturnType, TraitItem, TraitItemFn, Type, parse2,
};

struct SeamAttr {
    entries: Vec<Binding>,
    bound: bool,
    scope: Option<Expr>,
    software: bool,
    before: Option<Expr>,
    reply: Option<Expr>,
    state: Vec<StateField>,
    register_err: Option<Expr>,
}

struct Binding {
    domain: Expr,
    register: Expr,
    deregister: Expr,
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
        if key == "domain" || key == "register" || key == "deregister" {
            Ok(Self::Expr(key, input.parse()?))
        } else {
            Ok(Self::Type(key, input.parse()?))
        }
    }
}

fn parse_binding(list: &syn::MetaList) -> syn::Result<Binding> {
    let (mut domain, mut register, mut deregister) = (None, None, None);
    let mut types = Vec::new();
    for arg in list.parse_args_with(Punctuated::<BindArg, Comma>::parse_terminated)? {
        match arg {
            BindArg::Expr(key, value) if key == "domain" => domain = Some(value),
            BindArg::Expr(key, value) if key == "register" => register = Some(value),
            BindArg::Expr(_, value) => deregister = Some(value),
            BindArg::Type(key, ty) => types.push((key, ty)),
        }
    }
    Ok(Binding {
        domain: required(domain, "domain")?,
        register: required(register, "register")?,
        deregister: required(deregister, "deregister")?,
        types,
    })
}

fn required(value: Option<Expr>, key: &str) -> syn::Result<Expr> {
    value.ok_or_else(|| {
        syn::Error::new(
            Span::call_site(),
            format!("#[orca_seam] needs `{key} = ...`"),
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

impl SeamAttr {
    fn hooks(&self) -> syn::Result<TokenStream2> {
        match (&self.before, &self.reply) {
            (Some(before), Some(reply)) => {
                Ok(quote!(crate::seam::WireHooks { before: #before, reply: #reply }))
            }
            (None, None) => Ok(quote!(crate::seam::WireHooks::NONE)),
            (Some(hook), None) | (None, Some(hook)) => Err(syn::Error::new_spanned(
                hook,
                "#[orca_seam] takes before and reply together",
            )),
        }
    }
}

#[derive(Default)]
struct MethodMarks {
    name: bool,
    proxy: bool,
    op: Option<Expr>,
    named: bool,
    or_default: bool,
    or_else: Option<Expr>,
    guard: Option<Expr>,
    after: Option<Expr>,
    map_err: Option<Expr>,
    field: Option<Ident>,
}

impl MethodMarks {
    const fn proxies(&self) -> bool {
        self.proxy
            || self.op.is_some()
            || self.named
            || self.or_default
            || self.or_else.is_some()
            || self.guard.is_some()
            || self.after.is_some()
            || self.map_err.is_some()
    }
}

enum MethodMode {
    Name,
    Field(Ident),
    Proxied(MethodMarks),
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
}

#[must_use]
pub fn expand(attr: TokenStream2, item: TokenStream2) -> TokenStream2 {
    expand_seam(attr, item).unwrap_or_else(|e| e.to_compile_error())
}

fn expand_seam(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let attr = parse_seam_attr(attr)?;
    let mut seam: ItemTrait = parse2(item)?;
    if !seam.generics.params.is_empty() || seam.generics.where_clause.is_some() {
        return Err(syn::Error::new_spanned(
            &seam.generics,
            "#[orca_seam] supports associated types, not generic parameters",
        ));
    }
    let assoc: Vec<(Ident, TokenStream2)> = seam
        .items
        .iter()
        .filter_map(|item| {
            if let TraitItem::Type(ty) = item {
                let bounds = &ty.bounds;
                Some((ty.ident.clone(), quote!(#bounds)))
            } else {
                None
            }
        })
        .collect();
    if !assoc.is_empty() && !attr.bound {
        return Err(syn::Error::new(
            Span::call_site(),
            "a seam with associated types registers through bind(...)",
        ));
    }
    let call_domain = if attr.bound {
        quote!(self.domain)
    } else {
        let domain = &attr.entries[0].domain;
        quote!(#domain)
    };
    let ops = format_ident!("{}Op", seam.ident);
    let hooks = attr.hooks()?;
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
            let keys = take_arg_keys(f)?;
            proxy_method(&call_domain, &ops, &hooks, f, mode, &keys)
        })
        .collect::<syn::Result<Vec<_>>>()?;
    let (bodies, op_consts): (Vec<TokenStream2>, Vec<TokenStream2>) = methods
        .into_iter()
        .flatten()
        .map(|m| (m.tokens, m.op_const))
        .unzip();
    let seam_ident = &seam.ident;
    let vis = &seam.vis;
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
        entries,
        bound,
        scope,
        software,
        state,
        register_err,
        ..
    } = &attr;
    let state_idents: Vec<&Ident> = state.iter().map(|f| &f.ident).collect();
    let state_tys = state.iter().map(|f| &f.ty);
    let (software_param, software_arg, software_binding) = if *software {
        (
            quote!(software: &str,),
            quote!(software,),
            quote!(binding.software,),
        )
    } else {
        (quote!(), quote!(), quote!())
    };
    let registered_err = register_err.as_ref().map(|e| quote!(.map_err(#e)));
    let scoped = scope
        .as_ref()
        .map(|s| quote!(.scoped(crate::seam::NameScope::#s)));
    let assoc_idents: Vec<&Ident> = assoc.iter().map(|(ident, _)| ident).collect();
    let assoc_bounds = assoc.iter().map(|(_, bounds)| bounds);
    let (proxy_params, impl_params, assoc_impl) = if assoc.is_empty() {
        (quote!(), quote!(), quote!())
    } else {
        (
            quote!(<#(#assoc_idents),*>),
            quote!(<#(#assoc_idents: #assoc_bounds),*>),
            quote!(#(type #assoc_idents = #assoc_idents;)*),
        )
    };
    let (bound_fields, bound_inits) = if *bound {
        (
            quote!(domain: &'static str, wire: crate::seam::PhantomData<fn() -> (#(#assoc_idents,)*)>,),
            quote!(wire: crate::seam::PhantomData,),
        )
    } else {
        (quote!(), quote!())
    };
    let submits = entries
        .iter()
        .map(|entry| {
            let Binding {
                domain,
                register,
                deregister,
                types,
            } = entry;
            let domain_entry = if *bound {
                let bound_types = assoc_idents
                    .iter()
                    .map(|ident| {
                        types
                            .iter()
                            .find(|(key, _)| key == *ident)
                            .map(|(_, ty)| ty)
                            .ok_or_else(|| {
                                syn::Error::new_spanned(
                                    ident,
                                    "bind(...) must name every associated type",
                                )
                            })
                    })
                    .collect::<syn::Result<Vec<_>>>()?;
                let state_inits = state.iter().map(|f| {
                    let (ident, init) = (&f.ident, &f.init);
                    quote!(#ident: #init(&binding),)
                });
                quote!(crate::seam::SeamDomain::bound(
                    #domain,
                    |binding: crate::seam::SeamBinding<'_>| {
                        crate::seam::RegisterOutcome::into_result(#register(
                            #software_binding
                            crate::seam::Arc::new(#proxy::<#(#bound_types),*> {
                                name: binding.def.name.clone(),
                                domain: #domain,
                                #(#state_inits)*
                                invoke: binding.invoke,
                                #bound_inits
                            }),
                        )#registered_err)
                    },
                    #deregister,
                ))
            } else if *software || !state.is_empty() {
                let state_inits = state.iter().map(|f| &f.init);
                quote!(crate::seam::SeamDomain::bound(
                    #domain,
                    |binding: crate::seam::SeamBinding<'_>| {
                        register_from_def(
                            #software_binding
                            binding.def.name.clone(),
                            #(#state_inits(&binding),)*
                            binding.invoke,
                        )
                    },
                    #deregister,
                ))
            } else {
                quote!(crate::seam::SeamDomain::by_name(#domain, register_from_def, #deregister))
            };
            let submit = crate::orca_route::emit_inventory_submit(
                &quote!(crate::seam::inventory),
                &quote!(#domain_entry #scoped),
            );
            Ok(quote! {
                #[cfg(feature = "in-process")]
                #submit
            })
        })
        .collect::<syn::Result<Vec<_>>>()?;
    let register_fn = if *bound {
        quote!()
    } else {
        let register = &entries[0].register;
        let state_params = state.iter().map(|f| {
            let (ident, ty) = (&f.ident, &f.ty);
            quote!(#ident: #ty,)
        });
        quote! {
            #[cfg(feature = "in-process")]
            pub fn register_from_def(
                #software_param
                name: String,
                #(#state_params)*
                invoke: crate::seam::InvokeThunk,
            ) -> crate::seam::Result<()> {
                crate::seam::RegisterOutcome::into_result(#register(
                    #software_arg
                    crate::seam::Arc::new(#proxy { name, #(#state_idents,)* invoke }),
                )#registered_err)
            }
        }
    };
    Ok(quote! {
        #seam

        #[derive(Debug, Clone, Copy)]
        #vis struct #ops;

        impl #ops {
            #(#op_consts)*
        }

        #[cfg(feature = "in-process")]
        struct #proxy #proxy_params {
            name: String,
            #(#state_idents: #state_tys,)*
            invoke: crate::seam::InvokeThunk,
            #bound_fields
        }

        #[cfg(feature = "in-process")]
        #(#async_attrs)*
        impl #impl_params #seam_ident for #proxy #proxy_params {
            #assoc_impl
            #(#bodies)*
        }

        #register_fn

        #(#submits)*
    })
}

fn parse_seam_attr(attr: TokenStream2) -> syn::Result<SeamAttr> {
    let metas = Punctuated::<Meta, Comma>::parse_terminated.parse2(attr)?;
    let (mut domain, mut register, mut deregister, mut scope) = (None, None, None, None);
    let (mut before, mut reply, mut register_err) = (None, None, None);
    let mut state = Vec::new();
    let mut binds = Vec::new();
    let mut software = false;
    for meta in metas {
        match meta {
            Meta::Path(p) if p.is_ident("software") => software = true,
            Meta::NameValue(nv) if nv.path.is_ident("domain") => domain = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("register") => register = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("deregister") => deregister = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("scope") => scope = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("before") => before = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("reply") => reply = Some(nv.value),
            Meta::NameValue(nv) if nv.path.is_ident("register_err") => {
                register_err = Some(nv.value);
            }
            Meta::List(list) if list.path.is_ident("bind") => binds.push(parse_binding(&list)?),
            Meta::List(list) if list.path.is_ident("state") => {
                state.extend(
                    list.parse_args_with(Punctuated::<StateField, Comma>::parse_terminated)?,
                );
            }
            other @ (Meta::Path(_) | Meta::List(_) | Meta::NameValue(_)) => {
                return Err(syn::Error::new_spanned(
                    other,
                    "#[orca_seam] takes domain, register, deregister, bind, scope, software, before, reply, state and register_err",
                ));
            }
        }
    }
    let bound = !binds.is_empty();
    let entries = if bound {
        if domain.is_some() || register.is_some() || deregister.is_some() {
            return Err(syn::Error::new(
                Span::call_site(),
                "#[orca_seam] takes bind(...) or domain/register/deregister, not both",
            ));
        }
        binds
    } else {
        vec![Binding {
            domain: required(domain, "domain")?,
            register: required(register, "register")?,
            deregister: required(deregister, "deregister")?,
            types: Vec::new(),
        }]
    };
    Ok(SeamAttr {
        entries,
        bound,
        scope,
        software,
        before,
        reply,
        state,
        register_err,
    })
}

fn take_seam_marks(attrs: &mut Vec<Attribute>) -> syn::Result<Vec<Meta>> {
    let (marks, rest): (Vec<Attribute>, Vec<Attribute>) = std::mem::take(attrs)
        .into_iter()
        .partition(|a| a.path().is_ident("orca_seam"));
    *attrs = rest;
    let mut metas = Vec::new();
    for mark in marks {
        metas.extend(mark.parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)?);
    }
    Ok(metas)
}

fn set_once<T>(slot: &mut Option<T>, value: T, meta: &Meta) -> syn::Result<()> {
    if slot.replace(value).is_some() {
        return Err(syn::Error::new_spanned(
            meta,
            "a seam method sets each #[orca_seam] mark once",
        ));
    }
    Ok(())
}

fn set_flag(flag: &mut bool, meta: &Meta) -> syn::Result<()> {
    if std::mem::replace(flag, true) {
        return Err(syn::Error::new_spanned(
            meta,
            "a seam method sets each #[orca_seam] mark once",
        ));
    }
    Ok(())
}

fn take_mode(f: &mut TraitItemFn) -> syn::Result<MethodMode> {
    let mut marks = MethodMarks::default();
    for meta in take_seam_marks(&mut f.attrs)? {
        match &meta {
            Meta::Path(p) if p.is_ident("name") => set_flag(&mut marks.name, &meta)?,
            Meta::Path(p) if p.is_ident("proxy") => set_flag(&mut marks.proxy, &meta)?,
            Meta::Path(p) if p.is_ident("named") => set_flag(&mut marks.named, &meta)?,
            Meta::Path(p) if p.is_ident("or_default") => set_flag(&mut marks.or_default, &meta)?,
            Meta::NameValue(nv) if nv.path.is_ident("op") => {
                set_once(&mut marks.op, nv.value.clone(), &meta)?;
            }
            Meta::NameValue(nv) if nv.path.is_ident("or_else") => {
                set_once(&mut marks.or_else, nv.value.clone(), &meta)?;
            }
            Meta::NameValue(nv) if nv.path.is_ident("guard") => {
                set_once(&mut marks.guard, nv.value.clone(), &meta)?;
            }
            Meta::NameValue(nv) if nv.path.is_ident("after") => {
                set_once(&mut marks.after, nv.value.clone(), &meta)?;
            }
            Meta::NameValue(nv) if nv.path.is_ident("map_err") => {
                set_once(&mut marks.map_err, nv.value.clone(), &meta)?;
            }
            Meta::NameValue(nv) if nv.path.is_ident("field") => {
                let Expr::Path(path) = &nv.value else {
                    return Err(syn::Error::new_spanned(
                        &nv.value,
                        "field takes a state name",
                    ));
                };
                let Some(ident) = path.path.get_ident() else {
                    return Err(syn::Error::new_spanned(
                        &nv.value,
                        "field takes a state name",
                    ));
                };
                set_once(&mut marks.field, ident.clone(), &meta)?;
            }
            Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => {
                return Err(syn::Error::new_spanned(
                    &meta,
                    "a seam method takes name, field, proxy, op, named, or_default, or_else, guard, after or map_err",
                ));
            }
        }
    }
    if (marks.name || marks.field.is_some()) && marks.proxies() {
        return Err(syn::Error::new_spanned(
            &f.sig,
            "#[orca_seam(name)] and #[orca_seam(field)] cannot be combined with a proxy mark",
        ));
    }
    if marks.name && marks.field.is_some() {
        return Err(syn::Error::new_spanned(
            &f.sig,
            "a seam method takes name or field, not both",
        ));
    }
    if marks.guard.is_some() && marks.map_err.is_some() {
        return Err(syn::Error::new_spanned(
            &f.sig,
            "a seam method takes guard or map_err, not both",
        ));
    }
    if marks.or_default && marks.or_else.is_some() {
        return Err(syn::Error::new_spanned(
            &f.sig,
            "a seam method takes or_default or or_else, not both",
        ));
    }
    if let Some(field) = marks.field.take() {
        return Ok(MethodMode::Field(field));
    }
    Ok(if marks.name {
        MethodMode::Name
    } else if f.default.is_some() && !marks.proxies() {
        MethodMode::Inherited
    } else {
        MethodMode::Proxied(marks)
    })
}

fn take_arg_keys(f: &mut TraitItemFn) -> syn::Result<Vec<LitStr>> {
    let mut keys = Vec::new();
    for input in &mut f.sig.inputs {
        let FnArg::Typed(typed) = input else {
            continue;
        };
        let mut rename = None;
        for meta in take_seam_marks(&mut typed.attrs)? {
            match &meta {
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
                        "a seam argument takes #[orca_seam(rename = \"...\")]",
                    ));
                }
            }
        }
        let key = match rename {
            Some(key) => key,
            None => {
                let Pat::Ident(pat) = &*typed.pat else {
                    return Err(syn::Error::new_spanned(
                        &typed.pat,
                        "a seam argument needs a plain name or #[orca_seam(rename = \"...\")]",
                    ));
                };
                LitStr::new(&camel_case(&pat.ident.to_string()), Span::call_site())
            }
        };
        keys.push(key);
    }
    Ok(keys)
}

fn numbered_args(sig: &mut syn::Signature) -> Vec<Ident> {
    sig.inputs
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
        .collect()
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
    match boxed {
        Some(inner) => (Shape::Boxed, Some(inner)),
        None => (Shape::Blocking, output),
    }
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

fn proxy_method(
    domain: &TokenStream2,
    ops: &Ident,
    hooks: &TokenStream2,
    f: &TraitItemFn,
    mode: MethodMode,
    keys: &[LitStr],
) -> syn::Result<Option<ProxiedMethod>> {
    let mut sig = f.sig.clone();
    let marks = match mode {
        MethodMode::Inherited => return Ok(None),
        MethodMode::Name => {
            return Ok(Some(ProxiedMethod {
                tokens: quote!(#sig { &self.name }),
                op_const: quote!(),
            }));
        }
        MethodMode::Field(field) => {
            let body = if matches!(&sig.output, ReturnType::Type(_, ty) if matches!(**ty, Type::Reference(_)))
            {
                quote!(&self.#field)
            } else {
                quote!(self.#field.clone())
            };
            let op_name = format_ident!("{}", sig.ident.to_string().to_uppercase());
            let op_value = LitStr::new(&sig.ident.to_string(), Span::call_site());
            return Ok(Some(ProxiedMethod {
                tokens: quote!(#sig { #body }),
                op_const: quote!(pub const #op_name: &'static str = #op_value;),
            }));
        }
        MethodMode::Proxied(marks) => marks,
    };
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
    let op_name = format_ident!("{}", sig.ident.to_string().to_uppercase());
    let op_value = marks.op.clone().unwrap_or_else(|| {
        let lit = LitStr::new(&sig.ident.to_string(), Span::call_site());
        syn::parse_quote!(#lit)
    });
    let op_const = quote!(pub const #op_name: &'static str = #op_value;);
    let idents = numbered_args(&mut sig);
    let encoded = match idents.as_slice() {
        [one] if !marks.named => quote!(crate::seam::encode_arg(&#one)),
        _ => quote!(crate::seam::named_args([#((#keys, crate::seam::encode_arg(&#idents))),*])),
    };
    let (shape, value) = reply_shape(&sig);
    let unit = unit_reply(value.as_ref());
    let decoded = match unit {
        UnitReply::No => quote!(_),
        UnitReply::Bare | UnitReply::Fallible => quote!(crate::seam::IgnoredReply),
    };
    let error = if marks.map_err.is_some() {
        quote!(crate::seam::SeamCallError)
    } else {
        quote!(crate::seam::anyhow::Error)
    };
    let caller = match shape {
        Shape::Blocking => quote!(crate::seam::call_backend_blocking),
        Shape::Async | Shape::Boxed => quote!(crate::seam::call_backend),
    };
    let call = quote!(#caller::<#decoded, _, #error>(
        &self.invoke,
        #domain,
        &self.name,
        #ops::#op_name,
        #encoded,
        #hooks,
    ));
    let mut tail = quote!(out);
    if let Some(map_err) = &marks.map_err {
        tail = if idents.is_empty() {
            quote!(#tail.map_err(#map_err))
        } else {
            quote!(#tail.map_err(|e| #map_err(e, #(&#idents),*)))
        };
    }
    if !matches!(unit, UnitReply::No) {
        tail = quote!(#tail.map(|_: crate::seam::IgnoredReply| ()));
    }
    if let Some(after) = &marks.after {
        tail = quote!(#after(#tail, &self.name, #(&#idents),*));
    }
    let fallback = if let Some(or_else) = &marks.or_else {
        Some(quote!(#or_else))
    } else if marks.or_default || matches!(unit, UnitReply::Bare) {
        Some(quote!(crate::seam::default_on_error))
    } else {
        None
    };
    let plain = matches!(unit, UnitReply::No)
        && marks.after.is_none()
        && marks.map_err.is_none()
        && fallback.is_none();
    if let Some(fallback) = &fallback {
        tail = quote!(#tail.unwrap_or_else(#fallback));
    }
    let finish = |raw: TokenStream2| {
        if plain {
            raw
        } else {
            quote!(
                let out = #raw;
                #tail
            )
        }
    };
    let guard = marks.guard.as_ref().map(|g| quote!(#g(#(&#idents),*)));
    let body = match shape {
        Shape::Blocking => {
            let raw = match guard {
                Some(g) => quote!(#g.and_then(|()| #call)),
                None => call,
            };
            finish(raw)
        }
        Shape::Async => {
            let raw = match guard {
                Some(g) => quote!(match #g { Ok(()) => #call.await, Err(e) => Err(e) }),
                None => quote!(#call.await),
            };
            finish(raw)
        }
        Shape::Boxed => {
            if guard.is_none() && plain {
                call
            } else {
                let guarded = guard.as_ref().map(|g| quote!(let guarded = #g;));
                let raw = if guard.is_some() {
                    quote!(match guarded {
                        Ok(()) => reply.await,
                        Err(e) => Err(e),
                    })
                } else {
                    quote!(reply.await)
                };
                let finished = finish(raw);
                quote!(
                    #guarded
                    let reply = #call;
                    Box::pin(async move { #finished })
                )
            }
        }
    };
    let body = quote!({ #body });
    Ok(Some(ProxiedMethod {
        tokens: quote!(#sig #body),
        op_const,
    }))
}
