use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, quote};
use syn::{
    Attribute, Data, DeriveInput, Expr, Fields, Ident, Meta, Token, parse::Parse,
    parse::ParseStream, parse::Parser, parse_quote, punctuated::Punctuated,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrcaStructFlag {
    Args,
    NoDefault,
    Eq,
    PartialEq,
    Ord,
    Hash,
    Copy,
    Default,
    Verbatim,
    NoClone,
    NoDebug,
    SerializeOnly,
    DeserializeOnly,
    NoSchema,
    OmitEmpty,
    IgnoreCase,
}

#[derive(Debug, Default, Clone)]
pub struct PluginStructAttr {
    pub flags: std::collections::HashSet<OrcaStructFlag>,
    pub description: Option<syn::LitStr>,
    pub rename_all: Option<syn::LitStr>,
    pub crate_path: Option<syn::Path>,
    pub filter: Option<crate::listing::ListType>,
    pub sort: Option<crate::listing::ListType>,
    pub patch: Option<crate::listing::ListType>,
    pub draft: Option<crate::patching::DraftType>,
    pub settings: Option<crate::listing::ListType>,
    pub view: Option<syn::MetaList>,
}

const FLAGS: &str = "args|output|no_default|eq|partial_eq|ord|hash|copy|default|verbatim|no_clone|no_debug|serialize_only|deserialize_only|no_schema|omit_empty|ignore_case";

impl PluginStructAttr {
    #[must_use]
    pub fn has(&self, flag: OrcaStructFlag) -> bool {
        self.flags.contains(&flag)
    }

    fn set_flag(&mut self, id: &Ident) -> syn::Result<()> {
        let flag = match id.to_string().as_str() {
            "args" => OrcaStructFlag::Args,
            "no_default" => OrcaStructFlag::NoDefault,
            "eq" => OrcaStructFlag::Eq,
            "partial_eq" => OrcaStructFlag::PartialEq,
            "ord" => OrcaStructFlag::Ord,
            "hash" => OrcaStructFlag::Hash,
            "copy" => OrcaStructFlag::Copy,
            "default" => OrcaStructFlag::Default,
            "verbatim" => OrcaStructFlag::Verbatim,
            "no_clone" => OrcaStructFlag::NoClone,
            "no_debug" => OrcaStructFlag::NoDebug,
            "serialize_only" => OrcaStructFlag::SerializeOnly,
            "deserialize_only" => OrcaStructFlag::DeserializeOnly,
            "no_schema" => OrcaStructFlag::NoSchema,
            "omit_empty" => OrcaStructFlag::OmitEmpty,
            "ignore_case" => OrcaStructFlag::IgnoreCase,
            "output" => return Ok(()),
            other => {
                return Err(syn::Error::new(
                    id.span(),
                    format!("unknown orca_struct flag '{other}' (want: {FLAGS})"),
                ));
            }
        };
        self.flags.insert(flag);
        Ok(())
    }
}

impl PluginStructAttr {
    fn check_combinations(&self, span: proc_macro2::Span) -> syn::Result<()> {
        let conflict = if self.has(OrcaStructFlag::SerializeOnly)
            && self.has(OrcaStructFlag::DeserializeOnly)
        {
            Some("`serialize_only` and `deserialize_only` are mutually exclusive")
        } else if self.has(OrcaStructFlag::Eq) && self.has(OrcaStructFlag::PartialEq) {
            Some("`eq` already derives `PartialEq`; drop `partial_eq`")
        } else if self.has(OrcaStructFlag::Ord) && !self.has(OrcaStructFlag::Eq) {
            Some("`ord` requires `eq`")
        } else if self.has(OrcaStructFlag::Verbatim) && self.rename_all.is_some() {
            Some("`verbatim` and `rename_all` are mutually exclusive; keep `rename_all`")
        } else {
            None
        };
        conflict.map_or(Ok(()), |msg| Err(syn::Error::new(span, msg)))
    }
}

impl Parse for PluginStructAttr {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut out = Self::default();
        if input.is_empty() {
            return Ok(out);
        }
        let metas = Punctuated::<Meta, syn::Token![,]>::parse_terminated(input)?;
        for m in metas {
            match m {
                Meta::Path(p) => {
                    let id: Ident = p.get_ident().cloned().ok_or_else(|| {
                        syn::Error::new_spanned(&p, "expected an identifier flag")
                    })?;
                    out.set_flag(&id)?;
                }
                Meta::NameValue(nv) => {
                    let key = nv
                        .path
                        .get_ident()
                        .map_or_else(String::new, ToString::to_string);
                    match key.as_str() {
                        "crate" => out.crate_path = Some(crate::parse_path(&nv.value)?),
                        "description" => {
                            out.description =
                                Some(description_lit(&nv, out.description.is_some())?);
                        }
                        "rename_all" => {
                            out.rename_all = Some(rename_all_lit(&nv, out.rename_all.is_some())?);
                        }
                        other => {
                            return Err(syn::Error::new_spanned(
                                &nv.path,
                                format!("unknown orca::object key '{other}'"),
                            ));
                        }
                    }
                }
                Meta::List(list) if list.path.is_ident("filter") => {
                    out.filter = Some(crate::listing::ListType::parse(&list)?);
                }
                Meta::List(list) if list.path.is_ident("sort") => {
                    out.sort = Some(crate::listing::ListType::parse(&list)?);
                }
                Meta::List(list) if list.path.is_ident("patch") => {
                    out.patch = Some(crate::listing::ListType::parse(&list)?);
                }
                Meta::List(list) if list.path.is_ident("draft") => {
                    out.draft = Some(crate::patching::DraftType::parse(&list)?);
                }
                Meta::List(list) if list.path.is_ident("settings") => {
                    out.settings = Some(crate::listing::ListType::parse(&list)?);
                }
                Meta::List(list) if list.path.is_ident("view") => out.view = Some(list),
                other @ Meta::List(_) => {
                    return Err(syn::Error::new_spanned(
                        other,
                        format!(
                            "expected a flag ({FLAGS}), `description = \"...\"`, `rename_all = \"...\"`, `crate = ::path`, or a `filter`, `sort`, `patch`, `draft`, `settings` or `view` list"
                        ),
                    ));
                }
            }
        }
        out.check_combinations(input.span())?;
        Ok(out)
    }
}

fn map_plugin_meta(m: &Meta) -> syn::Result<TokenStream2> {
    match m {
        Meta::Path(p) => {
            let id = p
                .get_ident()
                .ok_or_else(|| syn::Error::new_spanned(p, "expected an identifier flag"))?
                .to_string();
            Ok(match id.as_str() {
                "skip" => quote! { skip },
                "skip_serializing" => quote! { skip_serializing },
                "skip_deserializing" => quote! { skip_deserializing },
                "default" => quote! { default },
                "flatten" => quote! { flatten },
                "untagged" => quote! { untagged },
                "transparent" => quote! { transparent },
                "other" => quote! { other },
                "borrow" => quote! { borrow },
                "deny_unknown" | "deny_unknown_fields" => quote! { deny_unknown_fields },
                "skip_if_none" => quote! { skip_serializing_if = "Option::is_none" },
                "optional" => quote! { default, skip_serializing_if = "Option::is_none" },
                other => {
                    return Err(syn::Error::new_spanned(
                        p,
                        format!("unknown #[orca(...)] flag '{other}'"),
                    ));
                }
            })
        }
        Meta::NameValue(nv) => {
            let key = nv
                .path
                .get_ident()
                .ok_or_else(|| syn::Error::new_spanned(&nv.path, "expected an identifier key"))?
                .to_string();
            let val = &nv.value;
            Ok(match key.as_str() {
                "rename_all" => quote! { rename_all = #val },
                "rename_all_fields" => quote! { rename_all_fields = #val },
                "rename" => quote! { rename = #val },
                "tag" => quote! { tag = #val },
                "content" => quote! { content = #val },
                "alias" => quote! { alias = #val },
                "with" => quote! { with = #val },
                "serialize_with" => quote! { serialize_with = #val },
                "deserialize_with" => quote! { deserialize_with = #val },
                "from" => quote! { from = #val },
                "into" => quote! { into = #val },
                "try_from" => quote! { try_from = #val },
                "bound" => quote! { bound = #val },
                "default" => quote! { default = #val },
                "skip_if" => quote! { skip_serializing_if = #val },
                other => {
                    return Err(syn::Error::new_spanned(
                        &nv.path,
                        format!("unknown #[orca(...)] key '{other}'"),
                    ));
                }
            })
        }
        Meta::List(l) if l.path.is_ident("bound") || l.path.is_ident("rename") => Ok(quote! { #l }),
        Meta::List(l) => Err(syn::Error::new_spanned(
            l,
            "nested #[orca(...)] lists are not supported",
        )),
    }
}

#[must_use]
pub fn is_orca_field_attr(a: &Attribute) -> bool {
    a.path().is_ident("orca")
}

pub(crate) fn split_orca_metas(
    attrs: &mut Vec<Attribute>,
    mut claim: impl FnMut(Meta) -> syn::Result<Option<Meta>>,
) -> syn::Result<()> {
    let mut kept: Vec<Attribute> = Vec::new();
    for attr in attrs.drain(..) {
        if !is_orca_field_attr(&attr) {
            kept.push(attr);
            continue;
        }
        let mut rest: Vec<Meta> = Vec::new();
        for meta in crate::listing::nested(attr.meta.require_list()?)? {
            rest.extend(claim(meta)?);
        }
        if !rest.is_empty() {
            kept.push(parse_quote! { #[orca( #( #rest ),* )] });
        }
    }
    *attrs = kept;
    Ok(())
}

pub(crate) fn named_fields_mut(item: &mut DeriveInput) -> impl Iterator<Item = &mut syn::Field> {
    let named = if let Data::Struct(data) = &mut item.data
        && let Fields::Named(named) = &mut data.fields
    {
        Some(named)
    } else {
        None
    };
    named.into_iter().flat_map(|named| named.named.iter_mut())
}

#[derive(Clone, Copy)]
enum ClapHelp {
    None,
    Arg,
    Value,
}

fn translate_attrs(attrs: &mut Vec<Attribute>, clap_help: ClapHelp) -> syn::Result<()> {
    let mut serde_parts: Vec<TokenStream2> = Vec::new();
    let mut description: Option<syn::LitStr> = None;
    for attr in attrs.iter() {
        if crate::is_doc_comment(attr) {
            return Err(syn::Error::new_spanned(
                attr,
                "doc comments are not descriptions; use `description = \"...\"` in `#[orca::object(...)]` on the item or `#[orca(...)]` on fields and variants",
            ));
        }
        if !is_orca_field_attr(attr) {
            continue;
        }
        let metas = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?;
        for m in &metas {
            match m {
                Meta::NameValue(nv) if nv.path.is_ident("description") => {
                    description = Some(description_lit(nv, description.is_some())?);
                }
                Meta::Path(_) | Meta::List(_) | Meta::NameValue(_) => {
                    serde_parts.push(map_plugin_meta(m)?);
                }
            }
        }
    }
    reject_repeated_keys(attrs, &serde_parts)?;
    attrs.retain(|a| !is_orca_field_attr(a));
    if let Some(d) = description {
        attrs.push(parse_quote! { #[schemars(description = #d)] });
        let text = d.value();
        let summary = syn::LitStr::new(text.split("\n\n").next().unwrap_or(&text), d.span());
        match clap_help {
            ClapHelp::Arg if !is_clap_group(attrs) => {
                attrs.push(parse_quote! { #[arg(help = #summary, long_help = #d)] });
            }
            ClapHelp::Value => attrs.push(parse_quote! { #[value(help = #summary)] }),
            ClapHelp::Arg | ClapHelp::None => {}
        }
    }
    if !serde_parts.is_empty() {
        attrs.push(parse_quote! { #[serde( #( #serde_parts ),* )] });
    }
    Ok(())
}

fn reject_repeated_keys(attrs: &[Attribute], translated: &[TokenStream2]) -> syn::Result<()> {
    let mut metas: Vec<Meta> = Vec::new();
    for attr in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        metas.extend(attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?);
    }
    for part in translated {
        metas.extend(Punctuated::<Meta, Token![,]>::parse_terminated.parse2(part.clone())?);
    }
    let mut seen: Vec<String> = Vec::new();
    for meta in &metas {
        let Some(key) = meta.path().get_ident().map(ToString::to_string) else {
            continue;
        };
        if key == "alias" {
            continue;
        }
        if seen.contains(&key) {
            return Err(syn::Error::new_spanned(
                meta,
                format!("duplicate `{key}`; give it once"),
            ));
        }
        seen.push(key);
    }
    Ok(())
}

fn description_lit(nv: &syn::MetaNameValue, duplicate: bool) -> syn::Result<syn::LitStr> {
    non_empty_lit(nv, duplicate, "description")
}

fn rename_all_lit(nv: &syn::MetaNameValue, duplicate: bool) -> syn::Result<syn::LitStr> {
    non_empty_lit(nv, duplicate, "rename_all")
}

fn non_empty_lit(nv: &syn::MetaNameValue, duplicate: bool, key: &str) -> syn::Result<syn::LitStr> {
    if duplicate {
        return Err(syn::Error::new_spanned(
            &nv.path,
            format!("duplicate `{key}`"),
        ));
    }
    if let Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(s),
        ..
    }) = &nv.value
        && !s.value().trim().is_empty()
    {
        Ok(s.clone())
    } else {
        Err(syn::Error::new_spanned(
            &nv.value,
            format!("`{key}` must be a non-empty string literal"),
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeriveCoverage {
    Always,
    Flag(&'static str),
}

#[must_use]
pub fn derive_coverage(trait_name: &str) -> Option<DeriveCoverage> {
    Some(match trait_name {
        "Serialize" | "Deserialize" | "JsonSchema" | "Clone" | "Debug" => DeriveCoverage::Always,
        "Copy" => DeriveCoverage::Flag("copy"),
        "PartialEq" => DeriveCoverage::Flag("partial_eq"),
        "Eq" => DeriveCoverage::Flag("eq"),
        "Hash" => DeriveCoverage::Flag("hash"),
        "Default" => DeriveCoverage::Flag("default"),
        "PartialOrd" | "Ord" => DeriveCoverage::Flag("ord"),
        "Args" | "ValueEnum" => DeriveCoverage::Flag("args"),
        _ => return None,
    })
}

fn reject_covered_derives(attrs: &[Attribute]) -> syn::Result<()> {
    for attr in attrs.iter().filter(|a| a.path().is_ident("derive")) {
        let paths = attr.parse_args_with(Punctuated::<syn::Path, Token![,]>::parse_terminated)?;
        for path in &paths {
            let Some(name) = path.segments.last().map(|s| s.ident.to_string()) else {
                continue;
            };
            let fix = match derive_coverage(&name) {
                None => continue,
                Some(DeriveCoverage::Always) => format!(
                    "`#[orca::object]` already derives `{name}`; remove it from `#[derive(...)]`"
                ),
                Some(DeriveCoverage::Flag(flag)) => format!(
                    "`#[orca::object]` derives `{name}`; remove it from `#[derive(...)]` and add the `{flag}` flag"
                ),
            };
            return Err(syn::Error::new_spanned(path, fix));
        }
    }
    Ok(())
}

fn serde_attr<'a>(attrs: impl IntoIterator<Item = &'a Attribute>) -> Option<&'a Attribute> {
    attrs.into_iter().find(|a| a.path().is_ident("serde"))
}

fn reject_raw_serde(item: &DeriveInput) -> syn::Result<()> {
    let inner = match &item.data {
        Data::Struct(s) => serde_attr(s.fields.iter().flat_map(|f| &f.attrs)),
        Data::Enum(e) => serde_attr(
            e.variants
                .iter()
                .flat_map(|v| v.attrs.iter().chain(v.fields.iter().flat_map(|f| &f.attrs))),
        ),
        Data::Union(_) => None,
    };
    serde_attr(&item.attrs).or(inner).map_or(Ok(()), |attr| {
        Err(syn::Error::new_spanned(
            attr,
            "write `#[orca(...)]` instead of `#[serde(...)]` on `orca_struct` items",
        ))
    })
}

fn reject_item_level_keys(attrs: &[Attribute]) -> syn::Result<()> {
    for attr in attrs {
        if !is_orca_field_attr(attr) {
            continue;
        }
        let metas = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?;
        for m in &metas {
            for key in ["description", "rename_all"] {
                if m.path().is_ident(key) {
                    return Err(syn::Error::new_spanned(
                        m,
                        format!("move `{key}` into `#[orca::object({key} = \"...\")]`"),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn is_clap_group(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("command")
            || (a.path().is_ident("clap") || a.path().is_ident("arg"))
                && a.meta.to_token_stream().to_string().contains("flatten")
            || a.path().is_ident("clap")
                && a.meta.to_token_stream().to_string().contains("subcommand")
            || a.path().is_ident("arg") && a.meta.to_token_stream().to_string().contains("skip")
    })
}

fn translate_item(item: &mut DeriveInput, args: bool) -> syn::Result<()> {
    translate_attrs(&mut item.attrs, ClapHelp::None)?;
    match &mut item.data {
        Data::Struct(s) => {
            let help = if args { ClapHelp::Arg } else { ClapHelp::None };
            translate_fields(&mut s.fields, help)?;
        }
        Data::Enum(e) => {
            let help = if args {
                ClapHelp::Value
            } else {
                ClapHelp::None
            };
            for v in &mut e.variants {
                translate_attrs(&mut v.attrs, help)?;
                translate_fields(&mut v.fields, ClapHelp::None)?;
            }
        }
        Data::Union(_) => {}
    }
    Ok(())
}

fn translate_fields(fields: &mut Fields, clap_help: ClapHelp) -> syn::Result<()> {
    match fields {
        Fields::Named(n) => {
            for f in &mut n.named {
                translate_attrs(&mut f.attrs, clap_help)?;
            }
        }
        Fields::Unnamed(u) => {
            for f in &mut u.unnamed {
                translate_attrs(&mut f.attrs, clap_help)?;
            }
        }
        Fields::Unit => {}
    }
    Ok(())
}

fn serde_names(attr: &Attribute, key: &str) -> bool {
    fn walk(tokens: TokenStream2, key: &str) -> bool {
        tokens.into_iter().any(|t| match t {
            proc_macro2::TokenTree::Ident(i) => i == key,
            proc_macro2::TokenTree::Group(g) => walk(g.stream(), key),
            proc_macro2::TokenTree::Punct(_) | proc_macro2::TokenTree::Literal(_) => false,
        })
    }
    attr.path().is_ident("serde") && walk(attr.meta.to_token_stream(), key)
}

fn denies_unknown_fields(item: &DeriveInput) -> syn::Result<bool> {
    let Data::Struct(s) = &item.data else {
        return Ok(false);
    };
    if s.fields
        .iter()
        .any(|f| f.attrs.iter().any(|a| serde_names(a, "flatten")))
    {
        return Ok(false);
    }
    if let Some(explicit) = item
        .attrs
        .iter()
        .find(|a| serde_names(a, "deny_unknown_fields"))
    {
        return Err(syn::Error::new_spanned(
            explicit,
            "`args` structs already deny unknown fields; remove `deny_unknown`",
        ));
    }
    Ok(true)
}

fn is_schemars_attr(attr: &Attribute) -> bool {
    attr.path().is_ident("schemars")
}

fn carries_schemars(item: &DeriveInput) -> bool {
    let fields_carry =
        |fields: &Fields| fields.iter().any(|f| f.attrs.iter().any(is_schemars_attr));
    item.attrs.iter().any(is_schemars_attr)
        || match &item.data {
            Data::Struct(s) => fields_carry(&s.fields),
            Data::Enum(e) => e
                .variants
                .iter()
                .any(|v| v.attrs.iter().any(is_schemars_attr) || fields_carry(&v.fields)),
            Data::Union(u) => u
                .fields
                .named
                .iter()
                .any(|f| f.attrs.iter().any(is_schemars_attr)),
        }
}

pub(crate) struct DependencyPath {
    pub(crate) path: TokenStream2,
    crate_attr: Option<String>,
}

pub(crate) fn dependency_path(attr: &PluginStructAttr, dependency: &str) -> DependencyPath {
    let ident = Ident::new(dependency, proc_macro2::Span::call_site());
    let anchor: syn::Path = match &attr.crate_path {
        Some(explicit) => explicit.clone(),
        None => match crate::data_dependency_path(dependency) {
            crate::DataPath::Direct => {
                return DependencyPath {
                    path: quote! { ::#ident },
                    crate_attr: None,
                };
            }
            crate::DataPath::Local => {
                return DependencyPath {
                    path: quote! { crate },
                    crate_attr: None,
                };
            }
            crate::DataPath::Reexport(lib) => {
                let lib = Ident::new(&lib, proc_macro2::Span::call_site());
                parse_quote!(::#lib)
            }
        },
    };
    let anchor_str = anchor.to_token_stream().to_string().replace(' ', "");
    DependencyPath {
        path: quote! { #anchor::#ident },
        crate_attr: Some(format!("{anchor_str}::{dependency}")),
    }
}

fn clap_scope_import(attr: &PluginStructAttr, args: bool) -> Result<Option<TokenStream2>, ()> {
    if !args || attr.crate_path.is_some() || crate::depends_directly("clap") {
        return Ok(None);
    }
    let lib = Ident::new(
        crate::clap_scope_anchor().ok_or(())?,
        proc_macro2::Span::call_site(),
    );
    Ok(Some(quote! { use ::#lib::clap_in_scope::*; }))
}

fn clap_scope_error() -> TokenStream2 {
    syn::Error::new(
        proc_macro2::Span::call_site(),
        "add `orca` (or `utils`) as a dependency to use `args`",
    )
    .to_compile_error()
}

fn prepare_item(attr: &PluginStructAttr, item: &mut DeriveInput) -> syn::Result<()> {
    let args = attr.has(OrcaStructFlag::Args);
    reject_covered_derives(&item.attrs)?;
    reject_item_level_keys(&item.attrs)?;
    translate_item(item, args)?;
    imply_option_defaults(item);
    if attr.has(OrcaStructFlag::OmitEmpty) {
        omit_empty(item);
    }
    if args {
        track_flattened_paths(attr, item);
    }
    if args && denies_unknown_fields(item)? {
        item.attrs
            .push(parse_quote! { #[serde(deny_unknown_fields)] });
    }
    if attr.has(OrcaStructFlag::NoSchema)
        && (attr.description.is_some() || attr.view.is_some() || carries_schemars(item))
    {
        return Err(syn::Error::new_spanned(
            &item.ident,
            "`no_schema` types take no `description` or `view`",
        ));
    }
    if let Some(d) = &attr.description {
        item.attrs
            .push(parse_quote! { #[schemars(description = #d)] });
    }
    if let Some(view) = &attr.view {
        let contract = dependency_path(attr, "contract").path;
        let wire_names = crate::view_hints::wire_names(attr, item)?;
        item.attrs
            .push(crate::view_hints::extension(&contract, view, &wire_names)?);
    }
    if let Some(case) = &attr.rename_all {
        item.attrs
            .push(parse_quote! { #[serde(rename_all = #case)] });
    } else if !attr.has(OrcaStructFlag::Verbatim) {
        item.attrs
            .push(parse_quote! { #[serde(rename_all = "camelCase")] });
    }
    Ok(())
}

fn track_flattened_paths(attr: &PluginStructAttr, item: &mut DeriveInput) {
    let Data::Struct(s) = &mut item.data else {
        return;
    };
    let utils = dependency_path(attr, "utils").path;
    let serde = dependency_path(attr, "serde").path;
    let with = format!("{utils}::field_path::deserialize_flattened").replace(' ', "");
    for field in &mut s.fields {
        if field.attrs.iter().any(|a| serde_names(a, "flatten")) {
            let ty = &field.ty;
            let bound = quote!(#ty: #serde::Deserialize<'de>).to_string();
            field.attrs.push(
                parse_quote! { #[serde(deserialize_with = #with, bound(deserialize = #bound))] },
            );
        }
    }
}

fn imply_option_defaults(item: &mut DeriveInput) {
    if item.attrs.iter().any(|a| {
        serde_names(a, "default") || serde_names(a, "transparent") || serde_names(a, "untagged")
    }) {
        return;
    }
    let params: Vec<String> = item
        .generics
        .type_params()
        .map(|p| p.ident.to_string())
        .collect();
    let mut fields: Vec<&mut syn::Field> = Vec::new();
    match &mut item.data {
        Data::Struct(s) => fields.extend(s.fields.iter_mut()),
        Data::Enum(e) => {
            for v in &mut e.variants {
                fields.extend(v.fields.iter_mut());
            }
        }
        Data::Union(_) => {}
    }
    for field in fields {
        let empty = type_name(&field.ty).as_deref() == Some("Option");
        let named = field.ident.is_some() && !mentions(&field.ty, &params);
        let settled = field.attrs.iter().any(|a| {
            ["default", "flatten", "skip", "with", "deserialize_with"]
                .iter()
                .any(|key| serde_names(a, key))
        });
        if empty && named && !settled {
            field.attrs.push(parse_quote! { #[serde(default)] });
        }
    }
}

fn mentions(ty: &syn::Type, params: &[String]) -> bool {
    fn walk(tokens: TokenStream2, params: &[String]) -> bool {
        tokens.into_iter().any(|t| match t {
            proc_macro2::TokenTree::Ident(i) => params.contains(&i.to_string()),
            proc_macro2::TokenTree::Group(g) => walk(g.stream(), params),
            proc_macro2::TokenTree::Punct(_) | proc_macro2::TokenTree::Literal(_) => false,
        })
    }
    walk(ty.to_token_stream(), params)
}

fn omit_empty(item: &mut DeriveInput) {
    for field in named_fields_mut(item) {
        let skip = match type_name(&field.ty).as_deref() {
            Some("Option") => "Option::is_none",
            Some("Vec") => "Vec::is_empty",
            Some(_) | None => continue,
        };
        if !field
            .attrs
            .iter()
            .any(|a| serde_names(a, "skip_serializing_if"))
        {
            field
                .attrs
                .push(parse_quote! { #[serde(skip_serializing_if = #skip)] });
        }
    }
}

fn type_name(ty: &syn::Type) -> Option<String> {
    let syn::Type::Path(path) = ty else {
        return None;
    };
    path.path.segments.last().map(|s| s.ident.to_string())
}

fn literal_defaults(attr: &PluginStructAttr, item: &mut DeriveInput) -> syn::Result<TokenStream2> {
    let ident = item.ident.clone();
    let generic = !item.generics.params.is_empty();
    let args = attr.has(OrcaStructFlag::Args);
    let mut fns: Vec<TokenStream2> = Vec::new();
    for field in named_fields_mut(item) {
        let mut value: Option<Expr> = None;
        split_orca_metas(&mut field.attrs, |meta| match meta {
            Meta::NameValue(nv) if nv.path.is_ident("default") => {
                if value.is_some() {
                    return Err(syn::Error::new_spanned(
                        &nv.path,
                        "duplicate `default`; give it once",
                    ));
                }
                value = Some(nv.value);
                Ok(None)
            }
            other @ (Meta::Path(_) | Meta::List(_) | Meta::NameValue(_)) => Ok(Some(other)),
        })?;
        let Some(value) = value else { continue };
        if generic {
            return Err(syn::Error::new_spanned(
                &value,
                "`default = <literal>` is not supported on generic types; give the field a `Default`",
            ));
        }
        let Some(name) = field.ident.clone() else {
            continue;
        };
        let fn_name = quote::format_ident!("orca_default_{name}");
        let ty = &field.ty;
        let path = format!("{ident}::{fn_name}");
        let text = matches!(
            &value,
            Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(_),
                ..
            })
        );
        let flag = matches!(
            &value,
            Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Bool(_),
                ..
            })
        );
        let body = if text {
            quote! { ::core::convert::From::from(#value) }
        } else {
            quote! { #value }
        };
        fns.push(quote! { fn #fn_name() -> #ty { #body } });
        field.attrs.push(parse_quote! { #[serde(default = #path)] });
        if args && !flag && !is_clap_group(&field.attrs) {
            field.attrs.push(if text {
                parse_quote! { #[arg(default_value = #value)] }
            } else {
                parse_quote! { #[arg(default_value_t = #value)] }
            });
        }
    }
    if fns.is_empty() {
        return Ok(TokenStream2::new());
    }
    Ok(quote! {
        impl #ident {
            #( #fns )*
        }
    })
}

fn field_roles(item: &mut DeriveInput) -> syn::Result<TokenStream2> {
    let ident = item.ident.clone();
    let mut gated: Vec<(Ident, syn::LitStr)> = Vec::new();
    for field in named_fields_mut(item) {
        let name = field.ident.clone();
        split_orca_metas(&mut field.attrs, |meta| match meta {
            Meta::NameValue(nv) if nv.path.is_ident("role") => {
                let role = crate::lit_str(&nv.value)?;
                let name = name.clone().ok_or_else(|| {
                    syn::Error::new_spanned(&nv.path, "`role` needs a named field")
                })?;
                gated.push((name, role));
                Ok(None)
            }
            other @ (Meta::Path(_) | Meta::List(_) | Meta::NameValue(_)) => Ok(Some(other)),
        })?;
    }
    if gated.is_empty() {
        return Ok(TokenStream2::new());
    }
    let contract = crate::crate_path("contract");
    let (fields, roles): (Vec<_>, Vec<_>) = gated.into_iter().unzip();
    Ok(quote! {
        impl #ident {
            #[must_use]
            pub fn required_role(&self) -> Option<&'static str> {
                [#( (self.#fields.is_some(), #roles) ),*]
                    .into_iter()
                    .filter_map(|(set, role)| set.then_some(role))
                    .max_by_key(|role| #contract::roles::role_rank(role))
            }
        }
    })
}

fn companions(attr: &PluginStructAttr, item: &mut DeriveInput) -> syn::Result<TokenStream2> {
    reject_raw_serde(item)?;
    let listing = crate::listing::generate(attr, item)?;
    let patching = crate::patching::generate(attr, item)?;
    let defaults = literal_defaults(attr, item)?;
    let roles = field_roles(item)?;
    let strings = crate::enum_strings::generate(attr, item)?;
    prepare_item(attr, item)?;
    Ok(quote! { #listing #patching #defaults #roles #strings })
}

#[must_use]
pub fn expand(attr: &PluginStructAttr, mut item: DeriveInput) -> TokenStream2 {
    let companions = match companions(attr, &mut item) {
        Ok(companions) => companions,
        Err(e) => return e.to_compile_error(),
    };
    let args = attr.has(OrcaStructFlag::Args);
    let schema = !attr.has(OrcaStructFlag::NoSchema);
    let serde = dependency_path(attr, "serde");
    let schemars = dependency_path(attr, "schemars");
    let serde_path = &serde.path;
    let schemars_path = &schemars.path;

    let is_enum = matches!(item.data, Data::Enum(_));
    let mut derives: Vec<TokenStream2> = Vec::new();
    let Ok(clap_scope) = clap_scope_import(attr, args) else {
        return clap_scope_error();
    };
    if args {
        let clap = dependency_path(attr, "clap").path;
        derives.push(if is_enum {
            quote! { #clap::ValueEnum }
        } else {
            quote! { #clap::Args }
        });
    }
    if !attr.has(OrcaStructFlag::DeserializeOnly) {
        derives.push(quote! { #serde_path::Serialize });
    }
    if !attr.has(OrcaStructFlag::SerializeOnly) {
        derives.push(quote! { #serde_path::Deserialize });
    }
    if schema {
        derives.push(quote! { #schemars_path::JsonSchema });
    }
    let args_default = args && !is_enum && !attr.has(OrcaStructFlag::NoDefault);
    let wants = [
        (
            !attr.has(OrcaStructFlag::NoClone),
            quote! { ::core::clone::Clone },
        ),
        (
            !attr.has(OrcaStructFlag::NoDebug),
            quote! { ::core::fmt::Debug },
        ),
        (
            attr.has(OrcaStructFlag::Copy),
            quote! { ::core::marker::Copy },
        ),
        (
            attr.has(OrcaStructFlag::Eq) || attr.has(OrcaStructFlag::PartialEq),
            quote! { ::core::cmp::PartialEq },
        ),
        (attr.has(OrcaStructFlag::Eq), quote! { ::core::cmp::Eq }),
        (
            attr.has(OrcaStructFlag::Ord),
            quote! { ::core::cmp::PartialOrd },
        ),
        (attr.has(OrcaStructFlag::Ord), quote! { ::core::cmp::Ord }),
        (
            attr.has(OrcaStructFlag::Hash),
            quote! { ::core::hash::Hash },
        ),
        (
            attr.has(OrcaStructFlag::Default) || args_default,
            quote! { ::core::default::Default },
        ),
    ];
    derives.extend(wants.into_iter().filter(|(on, _)| *on).map(|(_, d)| d));
    let serde_crate = serde.crate_attr.map(|p| quote! { #[serde(crate = #p)] });
    let schemars_crate = schemars
        .crate_attr
        .filter(|_| schema)
        .map(|p| quote! { #[schemars(crate = #p)] });

    quote! {
        #clap_scope
        #[derive( #( #derives ),* )]
        #serde_crate
        #schemars_crate
        #item

        #companions
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn in_toolkit(attr: &PluginStructAttr) -> PluginStructAttr {
        PluginStructAttr {
            crate_path: attr
                .crate_path
                .clone()
                .or_else(|| Some(parse_quote!(::plugin_toolkit))),
            ..attr.clone()
        }
    }

    fn expand_str(attr: &PluginStructAttr, item: TokenStream2) -> String {
        expand(&in_toolkit(attr), syn::parse2(item).unwrap()).to_string()
    }

    fn with(flags: &[OrcaStructFlag]) -> PluginStructAttr {
        PluginStructAttr {
            flags: flags.iter().copied().collect(),
            ..PluginStructAttr::default()
        }
    }

    fn args() -> PluginStructAttr {
        with(&[OrcaStructFlag::Args])
    }

    #[test]
    fn description_feeds_schema_and_clap_help() {
        let out = expand_str(
            &args(),
            quote! {
                pub struct A {
                    #[orca(description = "Short.\n\nLonger detail.")]
                    pub x: u32,
                }
            },
        );
        assert!(
            out.contains("schemars (description = \"Short.\\n\\nLonger detail.\")"),
            "{out}"
        );
        assert!(
            out.contains("arg (help = \"Short.\" , long_help = \"Short.\\n\\nLonger detail.\")"),
            "{out}"
        );
    }

    #[test]
    fn no_default_drops_only_the_default_derive() {
        let item = quote! {
            pub struct A {
                #[orca(description = "Short.")]
                pub x: u32,
            }
        };
        let defaulted = expand_str(&args(), item.clone());
        assert!(
            defaulted.contains(":: core :: default :: Default"),
            "{defaulted}"
        );
        let without = expand_str(
            &with(&[OrcaStructFlag::Args, OrcaStructFlag::NoDefault]),
            item,
        );
        assert!(!without.contains("Default"), "{without}");
        assert!(without.contains("clap :: Args"), "{without}");
        assert!(without.contains("arg (help = \"Short.\""), "{without}");
    }

    #[test]
    fn no_default_parses_as_a_flag() {
        let attr: PluginStructAttr = syn::parse2(quote! { args, no_default }).unwrap();
        assert!(attr.has(OrcaStructFlag::Args) && attr.has(OrcaStructFlag::NoDefault));
    }

    #[test]
    fn description_on_value_enum_variant_is_value_help() {
        let out = expand_str(
            &args(),
            quote! {
                pub enum E {
                    #[orca(description = "First.")]
                    A,
                }
            },
        );
        assert!(out.contains("value (help = \"First.\")"), "{out}");
        assert!(out.contains("schemars (description = \"First.\")"), "{out}");
    }

    #[test]
    fn description_on_clap_group_fields_adds_no_arg_help() {
        for group in [
            quote!(#[command(flatten)]),
            quote!(#[clap(flatten)]),
            quote!(#[clap(subcommand)]),
            quote!(#[command(subcommand)]),
        ] {
            let out = expand_str(
                &args(),
                quote! {
                    pub struct A {
                        #[orca(description = "Group.")]
                        #group
                        pub inner: Inner,
                    }
                },
            );
            assert!(!out.contains("arg (help"), "{out}");
            assert!(out.contains("schemars (description = \"Group.\")"), "{out}");
        }
    }

    #[test]
    fn description_without_args_flavor_is_schema_only() {
        let out = expand_str(
            &PluginStructAttr::default(),
            quote! {
                pub struct A {
                    #[orca(description = "X.")]
                    pub x: u32,
                }
            },
        );
        assert!(out.contains("schemars (description = \"X.\")"), "{out}");
        assert!(!out.contains("arg (help"), "{out}");
    }

    #[test]
    fn doc_comment_is_a_compile_error() {
        let out = expand_str(
            &PluginStructAttr::default(),
            quote! {
                pub struct A {
                    #[doc = "x"]
                    pub x: u32,
                }
            },
        );
        assert!(out.contains("compile_error"), "{out}");
        assert!(out.contains("doc comments are not descriptions"), "{out}");
    }

    #[test]
    fn description_must_be_a_non_empty_unique_string_literal() {
        for bad in [
            quote!(#[orca(description = "")]),
            quote!(#[orca(description = 3)]),
            quote!(#[orca(description = "a", description = "b")]),
        ] {
            let out = expand_str(
                &PluginStructAttr::default(),
                quote! {
                    pub struct A {
                        #bad
                        pub x: u32,
                    }
                },
            );
            assert!(out.contains("compile_error"), "{out}");
        }
    }

    #[test]
    fn defaults_derive_clone_debug_and_rename_camel_case() {
        let out = expand_str(
            &PluginStructAttr::default(),
            quote! { pub struct A { pub x: u32 } },
        );
        assert!(out.contains(":: core :: clone :: Clone"), "{out}");
        assert!(out.contains(":: core :: fmt :: Debug"), "{out}");
        assert!(out.contains("serde (rename_all = \"camelCase\")"), "{out}");
        assert!(!out.contains("PartialEq"), "{out}");
    }

    #[test]
    fn verbatim_and_explicit_rename_all_skip_the_camel_case_default() {
        let verbatim = expand_str(
            &with(&[OrcaStructFlag::Verbatim]),
            quote! { pub struct A { pub x: u32 } },
        );
        assert!(!verbatim.contains("rename_all"), "{verbatim}");
        let attr: PluginStructAttr = syn::parse2(quote! { rename_all = "snake_case" }).unwrap();
        let explicit = expand_str(&attr, quote! { pub enum E { A } });
        assert!(!explicit.contains("camelCase"), "{explicit}");
        assert!(
            explicit.contains("rename_all = \"snake_case\""),
            "{explicit}"
        );
    }

    #[test]
    fn rename_all_fields_alone_keeps_the_camel_case_variant_default() {
        let out = expand_str(
            &PluginStructAttr::default(),
            quote! {
                #[orca(rename_all_fields = "camelCase")]
                pub enum E { SomeVariant { some_field: u32 } }
            },
        );
        assert!(out.contains("serde (rename_all = \"camelCase\")"), "{out}");
        assert!(
            out.contains("serde (rename_all_fields = \"camelCase\")"),
            "{out}"
        );
    }

    #[test]
    fn flags_add_and_remove_derives() {
        let out = expand_str(
            &with(&[
                OrcaStructFlag::Eq,
                OrcaStructFlag::Hash,
                OrcaStructFlag::Copy,
                OrcaStructFlag::Default,
                OrcaStructFlag::NoClone,
                OrcaStructFlag::NoDebug,
            ]),
            quote! { pub struct A; },
        );
        for d in ["PartialEq", ":: Eq", "Hash", "Copy", "Default"] {
            assert!(out.contains(d), "{d}: {out}");
        }
        assert!(!out.contains("Clone") && !out.contains("Debug"), "{out}");
    }

    #[test]
    fn optional_field_defaults_and_skips_none() {
        let out = expand_str(
            &PluginStructAttr::default(),
            quote! {
                pub struct A {
                    #[orca(optional, description = "X.")]
                    pub x: Option<u32>,
                }
            },
        );
        assert!(
            out.contains("serde (default , skip_serializing_if = \"Option::is_none\")"),
            "{out}"
        );
    }

    #[test]
    fn type_description_is_a_schema_description() {
        let attr: PluginStructAttr = syn::parse2(quote! { eq, description = "A thing." }).unwrap();
        let out = expand_str(&attr, quote! { pub struct A { pub x: u32 } });
        assert!(
            out.contains("schemars (description = \"A thing.\")"),
            "{out}"
        );
    }

    #[test]
    fn one_direction_flags_derive_only_that_direction() {
        let item = quote! { pub struct A { pub x: u32 } };
        let ser = expand_str(&with(&[OrcaStructFlag::SerializeOnly]), item.clone());
        assert!(
            ser.contains("Serialize") && !ser.contains("Deserialize"),
            "{ser}"
        );
        assert!(ser.contains("JsonSchema"), "{ser}");
        let de = expand_str(&with(&[OrcaStructFlag::DeserializeOnly]), item);
        assert!(
            de.contains("Deserialize") && !de.contains("Serialize"),
            "{de}"
        );
        assert!(de.contains("JsonSchema"), "{de}");
    }

    #[test]
    fn one_direction_flags_parse_and_exclude_each_other() {
        let attr: PluginStructAttr = syn::parse2(quote! { serialize_only, no_schema }).unwrap();
        assert!(attr.has(OrcaStructFlag::SerializeOnly) && attr.has(OrcaStructFlag::NoSchema));
        let attr: PluginStructAttr = syn::parse2(quote! { deserialize_only }).unwrap();
        assert!(attr.has(OrcaStructFlag::DeserializeOnly));
        assert!(
            syn::parse2::<PluginStructAttr>(quote! { serialize_only, deserialize_only }).is_err()
        );
    }

    #[test]
    fn no_schema_drops_json_schema_and_its_crate_attr() {
        let out = expand_str(
            &with(&[OrcaStructFlag::NoSchema]),
            quote! { pub struct A { pub x: u32 } },
        );
        assert!(
            !out.contains("JsonSchema") && !out.contains("schemars"),
            "{out}"
        );
        assert!(
            out.contains("Serialize") && out.contains("Deserialize"),
            "{out}"
        );
    }

    #[test]
    fn no_schema_rejects_descriptions() {
        let attr: PluginStructAttr =
            syn::parse2(quote! { no_schema, description = "A thing." }).unwrap();
        let typed = expand_str(&attr, quote! { pub struct A { pub x: u32 } });
        assert!(typed.contains("compile_error"), "{typed}");
        let item_attr = expand_str(
            &with(&[OrcaStructFlag::NoSchema]),
            quote! {
                #[orca(description = "X.")]
                pub struct A { pub x: u32 }
            },
        );
        assert!(item_attr.contains("compile_error"), "{item_attr}");
    }

    fn assert_rejected(attr: &PluginStructAttr, item: TokenStream2, message: &str) {
        let out = expand_str(attr, item);
        assert!(out.contains("compile_error"), "{out}");
        assert!(out.contains(message), "{message}: {out}");
    }

    #[test]
    fn rename_all_argument_emits_serde_rename_all() {
        let attr: PluginStructAttr = syn::parse2(quote! { eq, rename_all = "kebab-case" }).unwrap();
        let out = expand_str(&attr, quote! { pub enum E { SomeVariant } });
        assert!(out.contains("serde (rename_all = \"kebab-case\")"), "{out}");
        assert!(!out.contains("camelCase"), "{out}");
    }

    #[test]
    fn rename_all_argument_rejects_bad_values_and_verbatim() {
        for bad in [
            quote! { rename_all = "" },
            quote! { rename_all = 3 },
            quote! { rename_all = "a", rename_all = "b" },
            quote! { verbatim, rename_all = "snake_case" },
        ] {
            assert!(syn::parse2::<PluginStructAttr>(bad).is_err());
        }
    }

    #[test]
    fn item_level_rename_all_is_rejected() {
        let move_it = "move `rename_all` into `#[orca::object(rename_all";
        let item = quote! {
            #[orca(rename_all = "snake_case")]
            pub enum E { A }
        };
        assert_rejected(&PluginStructAttr::default(), item.clone(), move_it);
        let attr: PluginStructAttr = syn::parse2(quote! { rename_all = "snake_case" }).unwrap();
        assert_rejected(&attr, item, move_it);
    }

    #[test]
    fn raw_serde_is_rejected_naming_the_orca_form() {
        for item in [
            quote! {
                #[serde(rename_all = "snake_case")]
                pub enum E { A }
            },
            quote! {
                pub struct A {
                    #[serde(rename = "b")]
                    pub a: u32,
                }
            },
            quote! {
                pub enum E {
                    #[serde(rename = "b")]
                    A,
                }
            },
        ] {
            assert_rejected(&PluginStructAttr::default(), item, "write `#[orca(...)]`");
        }
    }

    #[test]
    fn option_fields_default_unless_the_struct_does() {
        let out = expand_str(
            &PluginStructAttr::default(),
            quote! {
                pub struct A {
                    pub a: Option<u32>,
                    pub b: Vec<u32>,
                    pub c: u32,
                    #[orca(optional)]
                    pub d: Option<u32>,
                }
            },
        );
        assert_eq!(out.matches("serde (default)").count(), 1, "{out}");
        let whole = expand_str(
            &with(&[OrcaStructFlag::Default]),
            quote! {
                #[orca(default)]
                pub struct A {
                    pub a: Option<u32>,
                }
            },
        );
        assert_eq!(whole.matches("default").count(), 2, "{whole}");
    }

    #[test]
    fn item_level_description_is_rejected() {
        let item = quote! {
            #[orca(deny_unknown, description = "X.")]
            pub struct A { pub x: u32 }
        };
        let move_it = "move `description` into `#[orca::object(description";
        assert_rejected(&PluginStructAttr::default(), item.clone(), move_it);
        let both: PluginStructAttr = syn::parse2(quote! { description = "Y." }).unwrap();
        assert_rejected(&both, item, move_it);
    }

    #[test]
    fn item_level_orca_keys_other_than_description_and_rename_all_stay() {
        let out = expand_str(
            &PluginStructAttr::default(),
            quote! {
                #[orca(deny_unknown)]
                pub struct A { pub x: u32 }
            },
        );
        assert!(out.contains("serde (deny_unknown_fields)"), "{out}");
    }

    #[test]
    fn ord_and_partial_eq_flags_derive_their_traits() {
        let attr: PluginStructAttr = syn::parse2(quote! { eq, ord }).unwrap();
        let out = expand_str(&attr, quote! { pub enum E { A } });
        for d in [
            "cmp :: PartialEq",
            "cmp :: Eq",
            "cmp :: PartialOrd",
            "cmp :: Ord",
        ] {
            assert!(out.contains(d), "{d}: {out}");
        }
        let attr: PluginStructAttr = syn::parse2(quote! { partial_eq }).unwrap();
        let out = expand_str(&attr, quote! { pub struct A { pub x: f64 } });
        assert!(out.contains("cmp :: PartialEq"), "{out}");
        assert!(!out.contains("cmp :: Eq") && !out.contains("Ord"), "{out}");
    }

    #[test]
    fn ord_requires_eq_and_partial_eq_excludes_eq() {
        for bad in [
            quote! { ord },
            quote! { partial_eq, ord },
            quote! { eq, partial_eq },
        ] {
            assert!(syn::parse2::<PluginStructAttr>(bad).is_err());
        }
    }

    #[test]
    fn covered_derives_are_rejected_naming_the_fix() {
        for (derive, message) in [
            (quote!(Clone), "already derives `Clone`"),
            (quote!(serde::Serialize), "already derives `Serialize`"),
            (quote!(schemars::JsonSchema), "already derives `JsonSchema`"),
            (quote!(Copy), "add the `copy` flag"),
            (quote!(PartialEq), "add the `partial_eq` flag"),
            (quote!(Eq), "add the `eq` flag"),
            (quote!(Hash), "add the `hash` flag"),
            (quote!(Default), "add the `default` flag"),
            (quote!(PartialOrd), "add the `ord` flag"),
            (quote!(Ord), "add the `ord` flag"),
            (quote!(clap::ValueEnum), "add the `args` flag"),
            (quote!(clap::Args), "add the `args` flag"),
        ] {
            assert_rejected(
                &PluginStructAttr::default(),
                quote! {
                    #[derive(Other, #derive)]
                    pub struct A { pub x: u32 }
                },
                message,
            );
        }
    }

    #[test]
    fn args_structs_deny_unknown_fields_unless_flattened() {
        let strict = expand_str(&args(), quote! { pub struct A { pub x: u32 } });
        assert!(strict.contains("serde (deny_unknown_fields)"), "{strict}");
        let open = expand_str(
            &args(),
            quote! {
                pub struct A {
                    #[orca(flatten)]
                    pub inner: Inner,
                }
            },
        );
        assert!(!open.contains("deny_unknown_fields"), "{open}");
        let plain = expand_str(
            &PluginStructAttr::default(),
            quote! { pub struct A { pub x: u32 } },
        );
        assert!(!plain.contains("deny_unknown_fields"), "{plain}");
        let value_enum = expand_str(&args(), quote! { pub enum E { A } });
        assert!(!value_enum.contains("deny_unknown_fields"), "{value_enum}");
    }

    #[test]
    fn args_structs_reject_a_redundant_deny_unknown() {
        assert_rejected(
            &args(),
            quote! {
                #[orca(deny_unknown)]
                pub struct A { pub x: u32 }
            },
            "`args` structs already deny unknown fields",
        );
    }

    #[test]
    fn uncovered_derives_stay() {
        let out = expand_str(
            &PluginStructAttr::default(),
            quote! {
                #[derive(utoipa::ToSchema)]
                pub struct A { pub x: u32 }
            },
        );
        assert!(!out.contains("compile_error"), "{out}");
        assert!(out.contains("derive (utoipa :: ToSchema)"), "{out}");
    }

    #[test]
    fn no_schema_rejects_field_and_variant_descriptions() {
        let no_schema = with(&[OrcaStructFlag::NoSchema]);
        for item in [
            quote! {
                pub struct A {
                    #[orca(description = "X.")]
                    pub x: u32,
                }
            },
            quote! {
                pub enum E {
                    #[orca(description = "First.")]
                    A,
                }
            },
            quote! {
                pub enum E {
                    B {
                        #[orca(description = "Y.")]
                        y: u32,
                    },
                }
            },
        ] {
            let out = expand_str(&no_schema, item);
            assert!(out.contains("compile_error"), "{out}");
            assert!(
                out.contains("`no_schema` types take no `description`"),
                "{out}"
            );
        }
    }

    #[test]
    fn omit_empty_skips_empty_options_and_vecs_once() {
        let out = expand_str(
            &with(&[OrcaStructFlag::OmitEmpty]),
            quote! {
                pub struct A {
                    pub a: Option<u32>,
                    pub tags: Vec<String>,
                    #[orca(optional)]
                    pub b: Option<u32>,
                    pub n: u32,
                }
            },
        );
        assert_eq!(
            out.matches("skip_serializing_if = \"Option::is_none\"")
                .count(),
            2,
            "{out}"
        );
        assert_eq!(
            out.matches("skip_serializing_if = \"Vec::is_empty\"")
                .count(),
            1,
            "{out}"
        );
    }

    #[test]
    fn literal_default_generates_one_fn_for_serde_and_clap() {
        let out = expand_str(
            &args(),
            quote! {
                pub struct A {
                    #[orca(default = 14)]
                    pub days: u32,
                    #[orca(default = "wolf")]
                    pub agent: String,
                    #[orca(default = true)]
                    pub on: bool,
                }
            },
        );
        assert!(
            out.contains("serde (default = \"A::orca_default_days\")"),
            "{out}"
        );
        assert!(
            out.contains("fn orca_default_days () -> u32 { 14 }"),
            "{out}"
        );
        assert!(out.contains("arg (default_value_t = 14)"), "{out}");
        assert!(out.contains("arg (default_value = \"wolf\")"), "{out}");
        assert!(!out.contains("default_value_t = true"), "{out}");
    }

    #[test]
    fn repeated_keys_are_rejected() {
        for item in [
            quote! {
                pub struct A {
                    #[orca(default, default)]
                    pub a: u32,
                }
            },
            quote! {
                pub struct A {
                    #[orca(default = 1)]
                    #[orca(default = 2)]
                    pub a: u32,
                }
            },
            quote! {
                pub struct A {
                    #[orca(default = 1)]
                    #[orca(default)]
                    pub a: u32,
                }
            },
            quote! {
                pub struct A {
                    #[orca(optional, default)]
                    pub a: Option<u32>,
                }
            },
        ] {
            assert_rejected(&PluginStructAttr::default(), item, "duplicate `default`");
        }
    }
}
