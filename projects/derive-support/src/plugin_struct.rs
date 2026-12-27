use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, quote};
use syn::{
    Attribute, Data, DeriveInput, Expr, Fields, Ident, Meta, Token, parse::Parse,
    parse::ParseStream, parse_quote, punctuated::Punctuated,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrcaStructFlag {
    Args,
    NoDefault,
    Eq,
    Hash,
    Copy,
    Default,
    Verbatim,
    NoClone,
    NoDebug,
    SerializeOnly,
    DeserializeOnly,
    NoSchema,
}

#[derive(Debug, Default)]
pub struct PluginStructAttr {
    pub flags: std::collections::HashSet<OrcaStructFlag>,
    pub description: Option<syn::LitStr>,
    pub crate_path: Option<syn::Path>,
}

const FLAGS: &str = "args|output|no_default|eq|hash|copy|default|verbatim|no_clone|no_debug|serialize_only|deserialize_only|no_schema";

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
            "hash" => OrcaStructFlag::Hash,
            "copy" => OrcaStructFlag::Copy,
            "default" => OrcaStructFlag::Default,
            "verbatim" => OrcaStructFlag::Verbatim,
            "no_clone" => OrcaStructFlag::NoClone,
            "no_debug" => OrcaStructFlag::NoDebug,
            "serialize_only" => OrcaStructFlag::SerializeOnly,
            "deserialize_only" => OrcaStructFlag::DeserializeOnly,
            "no_schema" => OrcaStructFlag::NoSchema,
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
                        other => {
                            return Err(syn::Error::new_spanned(
                                &nv.path,
                                format!("unknown orca_struct key '{other}'"),
                            ));
                        }
                    }
                }
                other @ Meta::List(_) => {
                    return Err(syn::Error::new_spanned(
                        other,
                        format!(
                            "expected a flag ({FLAGS}), `description = \"...\"`, or `crate = ::path`"
                        ),
                    ));
                }
            }
        }
        if out.has(OrcaStructFlag::SerializeOnly) && out.has(OrcaStructFlag::DeserializeOnly) {
            return Err(syn::Error::new(
                input.span(),
                "`serialize_only` and `deserialize_only` are mutually exclusive",
            ));
        }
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
                "default" => quote! { default },
                "flatten" => quote! { flatten },
                "untagged" => quote! { untagged },
                "transparent" => quote! { transparent },
                "deny_unknown" => quote! { deny_unknown_fields },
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
                "rename" => quote! { rename = #val },
                "tag" => quote! { tag = #val },
                "content" => quote! { content = #val },
                "alias" => quote! { alias = #val },
                "with" => quote! { with = #val },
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
                "doc comments are not descriptions; use `#[orca(description = \"...\")]`",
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

fn description_lit(nv: &syn::MetaNameValue, duplicate: bool) -> syn::Result<syn::LitStr> {
    if duplicate {
        return Err(syn::Error::new_spanned(&nv.path, "duplicate `description`"));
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
            "`description` must be a non-empty string literal",
        ))
    }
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

fn names_rename_all(attr: &Attribute) -> bool {
    fn walk(tokens: TokenStream2) -> bool {
        tokens.into_iter().any(|t| match t {
            proc_macro2::TokenTree::Ident(i) => i == "rename_all",
            proc_macro2::TokenTree::Group(g) => walk(g.stream()),
            proc_macro2::TokenTree::Punct(_) | proc_macro2::TokenTree::Literal(_) => false,
        })
    }
    attr.path().is_ident("serde") && walk(attr.meta.to_token_stream())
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

struct DependencyPath {
    path: TokenStream2,
    crate_attr: Option<String>,
}

fn dependency_path(attr: &PluginStructAttr, dependency: &str) -> DependencyPath {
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

#[must_use]
pub fn expand(attr: &PluginStructAttr, mut item: DeriveInput) -> TokenStream2 {
    let args = attr.has(OrcaStructFlag::Args);
    if let Err(e) = translate_item(&mut item, args) {
        return e.to_compile_error();
    }
    let schema = !attr.has(OrcaStructFlag::NoSchema);
    if !schema && (attr.description.is_some() || carries_schemars(&item)) {
        return syn::Error::new_spanned(&item.ident, "`no_schema` types take no `description`")
            .to_compile_error();
    }
    if let Some(d) = &attr.description {
        item.attrs
            .push(parse_quote! { #[schemars(description = #d)] });
    }
    if !attr.has(OrcaStructFlag::Verbatim) && !item.attrs.iter().any(names_rename_all) {
        item.attrs
            .push(parse_quote! { #[serde(rename_all = "camelCase")] });
    }
    let serde = dependency_path(attr, "serde");
    let schemars = dependency_path(attr, "schemars");
    let serde_path = &serde.path;
    let schemars_path = &schemars.path;

    let is_enum = matches!(item.data, Data::Enum(_));
    let mut derives: Vec<TokenStream2> = Vec::new();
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
            attr.has(OrcaStructFlag::Eq),
            quote! { ::core::cmp::PartialEq },
        ),
        (attr.has(OrcaStructFlag::Eq), quote! { ::core::cmp::Eq }),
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
        #[derive( #( #derives ),* )]
        #serde_crate
        #schemars_crate
        #item
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expand_str(attr: &PluginStructAttr, item: TokenStream2) -> String {
        expand(attr, syn::parse2(item).unwrap()).to_string()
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
        let explicit = expand_str(
            &PluginStructAttr::default(),
            quote! {
                #[orca(rename_all = "snake_case")]
                pub enum E { A }
            },
        );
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
                #[serde(rename_all_fields = "camelCase")]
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
}
