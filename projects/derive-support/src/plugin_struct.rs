use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, quote};
use syn::{
    Attribute, Data, DeriveInput, Expr, Fields, Ident, Meta, Token, parse::Parse,
    parse::ParseStream, parse_quote, punctuated::Punctuated,
};

#[derive(Debug)]
pub struct PluginStructAttr {
    pub args: bool,
    pub no_default: bool,
    pub crate_path: syn::Path,
}

impl Default for PluginStructAttr {
    fn default() -> Self {
        Self {
            args: false,
            no_default: false,
            crate_path: crate::default_crate_path(),
        }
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
                    match id.to_string().as_str() {
                        "args" => out.args = true,
                        "no_default" => out.no_default = true,
                        "output" => {}
                        other => {
                            return Err(syn::Error::new(
                                id.span(),
                                format!(
                                    "unknown plugin_struct flag '{other}' (want: args|output|no_default)"
                                ),
                            ));
                        }
                    }
                }
                Meta::NameValue(nv) => {
                    let key = nv
                        .path
                        .get_ident()
                        .map_or_else(String::new, ToString::to_string);
                    match key.as_str() {
                        "crate" => out.crate_path = crate::parse_path(&nv.value)?,
                        other => {
                            return Err(syn::Error::new_spanned(
                                &nv.path,
                                format!("unknown plugin_struct key '{other}'"),
                            ));
                        }
                    }
                }
                other @ Meta::List(_) => {
                    return Err(syn::Error::new_spanned(
                        other,
                        "expected `args`, `output`, `no_default`, or `crate = ::path`",
                    ));
                }
            }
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
                other => {
                    return Err(syn::Error::new_spanned(
                        p,
                        format!("unknown #[plugin(...)] flag '{other}'"),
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
                        format!("unknown #[plugin(...)] key '{other}'"),
                    ));
                }
            })
        }
        Meta::List(l) => Err(syn::Error::new_spanned(
            l,
            "nested #[plugin(...)] lists are not supported",
        )),
    }
}

#[must_use]
pub fn is_orca_field_attr(a: &Attribute) -> bool {
    a.path().is_ident("orca") || a.path().is_ident("plugin")
}

#[must_use]
pub fn deprecated_plugin_attr_span(item: &DeriveInput) -> Option<proc_macro2::Span> {
    use syn::spanned::Spanned;
    fn scan(attrs: &[Attribute]) -> Option<proc_macro2::Span> {
        attrs
            .iter()
            .find(|a| a.path().is_ident("plugin"))
            .map(Spanned::span)
    }
    if let Some(s) = scan(&item.attrs) {
        return Some(s);
    }
    match &item.data {
        Data::Struct(s) => s.fields.iter().find_map(|f| scan(&f.attrs)),
        Data::Enum(e) => e
            .variants
            .iter()
            .find_map(|v| scan(&v.attrs).or_else(|| v.fields.iter().find_map(|f| scan(&f.attrs)))),
        Data::Union(u) => u.fields.named.iter().find_map(|f| scan(&f.attrs)),
    }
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

#[must_use]
pub fn expand(attr: &PluginStructAttr, mut item: DeriveInput) -> TokenStream2 {
    let plugin_attr_shim = deprecated_plugin_attr_span(&item).map(|span| {
        crate::deprecation_shim(
            span,
            "the `#[plugin(...)]` field attribute is deprecated — rename it to `#[orca(...)]` as soon as possible as this will go away in a near-term release.",
        )
    });
    if let Err(e) = translate_item(&mut item, attr.args) {
        return e.to_compile_error();
    }
    let crate_path = &attr.crate_path;
    let crate_path_str = crate_path.to_token_stream().to_string().replace(' ', "");
    let serde_path = format!("{crate_path_str}::serde");
    let schemars_path = format!("{crate_path_str}::schemars");

    let is_enum = matches!(item.data, Data::Enum(_));
    let derives = if attr.args && is_enum {
        quote! {
            #[derive(
                #crate_path::clap::ValueEnum,
                #crate_path::serde::Serialize,
                #crate_path::serde::Deserialize,
                #crate_path::schemars::JsonSchema,
            )]
        }
    } else if attr.args {
        let default = (!attr.no_default).then(|| quote! { ::core::default::Default, });
        quote! {
            #[derive(
                #crate_path::clap::Args,
                #crate_path::serde::Serialize,
                #crate_path::serde::Deserialize,
                #crate_path::schemars::JsonSchema,
                #default
            )]
        }
    } else {
        quote! {
            #[derive(
                #crate_path::serde::Serialize,
                #crate_path::serde::Deserialize,
                #crate_path::schemars::JsonSchema,
            )]
        }
    };

    quote! {
        #derives
        #[serde(crate = #serde_path)]
        #[schemars(crate = #schemars_path)]
        #item
        #plugin_attr_shim
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expand_str(attr: &PluginStructAttr, item: TokenStream2) -> String {
        expand(attr, syn::parse2(item).unwrap()).to_string()
    }

    fn args() -> PluginStructAttr {
        PluginStructAttr {
            args: true,
            ..PluginStructAttr::default()
        }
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
        let with = expand_str(&args(), item.clone());
        assert!(with.contains(":: core :: default :: Default"), "{with}");
        let without = expand_str(
            &PluginStructAttr {
                no_default: true,
                ..args()
            },
            item,
        );
        assert!(!without.contains("Default"), "{without}");
        assert!(without.contains("clap :: Args"), "{without}");
        assert!(without.contains("arg (help = \"Short.\""), "{without}");
    }

    #[test]
    fn no_default_parses_as_a_flag() {
        let attr: PluginStructAttr = syn::parse2(quote! { args, no_default }).unwrap();
        assert!(attr.args && attr.no_default);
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
    fn deprecated_plugin_field_attr_maps_to_serde_and_flags_deprecation() {
        let out = expand_str(
            &PluginStructAttr::default(),
            quote! {
                #[serde(rename_all = "camelCase")]
                pub struct LegacyAliasArgs {
                    #[plugin(rename = "renamedField")]
                    pub some_field: String,
                }
            },
        );
        assert!(out.contains("serde (rename = \"renamedField\")"), "{out}");
        assert!(!out.contains("# [plugin"), "{out}");
        assert!(out.contains("OrcaDeprecatedNaming"), "{out}");
        assert!(
            out.contains("`#[plugin(...)]` field attribute is deprecated"),
            "{out}"
        );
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
}
