use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{Attribute, Data, DeriveInput, Fields, Meta, Token, punctuated::Punctuated};

use crate::plugin_struct::{OrcaStructFlag, PluginStructAttr, dependency_path, split_orca_metas};

struct VariantNames {
    ident: syn::Ident,
    name: String,
    aliases: Vec<String>,
}

pub(crate) fn generate(
    attr: &PluginStructAttr,
    item: &mut DeriveInput,
) -> syn::Result<TokenStream2> {
    let untagged = keys(&item.attrs)?
        .iter()
        .any(|m| m.path().is_ident("untagged"));
    let generic = !item.generics.params.is_empty();
    let Data::Enum(data) = &mut item.data else {
        return Ok(TokenStream2::new());
    };
    if generic
        || untagged
        || data.variants.is_empty()
        || data
            .variants
            .iter()
            .any(|v| !matches!(v.fields, Fields::Unit))
    {
        return Ok(TokenStream2::new());
    }
    let rule = attr.rename_all.as_ref().map_or_else(
        || (!attr.has(OrcaStructFlag::Verbatim)).then(|| "camelCase".to_owned()),
        |lit| Some(lit.value()),
    );
    let ignore_case = attr.has(OrcaStructFlag::IgnoreCase);
    let mut variants = Vec::new();
    for v in &mut data.variants {
        let mut aliases = Vec::new();
        split_orca_metas(&mut v.attrs, |meta| match meta {
            Meta::NameValue(nv) if nv.path.is_ident("alias") => {
                let alias = crate::lit_str(&nv.value)?.value();
                aliases.push(if ignore_case {
                    alias.to_ascii_lowercase()
                } else {
                    alias
                });
                Ok(None)
            }
            other @ (Meta::Path(_) | Meta::List(_) | Meta::NameValue(_)) => Ok(Some(other)),
        })?;
        let mut name = None;
        for meta in keys(&v.attrs)? {
            if let Meta::NameValue(nv) = &meta
                && nv.path.is_ident("rename")
            {
                name = Some(crate::lit_str(&nv.value)?.value());
            }
        }
        let name = name.unwrap_or_else(|| rename(&v.ident.to_string(), rule.as_deref()));
        variants.push(VariantNames {
            ident: v.ident.clone(),
            name,
            aliases,
        });
    }
    Ok(emit(attr, item, &variants, ignore_case))
}

fn emit(
    attr: &PluginStructAttr,
    item: &DeriveInput,
    variants: &[VariantNames],
    ignore_case: bool,
) -> TokenStream2 {
    let ident = &item.ident;
    let utils = crate::enum_str_home().map_or_else(
        || dependency_path(attr, "utils").path,
        |home| quote! { #home },
    );
    let unknown = quote! { #utils::enum_str::UnknownVariant };
    let kind = words(&ident.to_string());
    let receiver = if attr.has(OrcaStructFlag::Copy) {
        quote! { self }
    } else {
        quote! { &self }
    };
    let as_str_arms = variants.iter().map(|v| {
        let (variant, name) = (&v.ident, &v.name);
        quote! { Self::#variant => #name }
    });
    let parse_arms = variants.iter().map(|v| {
        let variant = &v.ident;
        let name = if ignore_case {
            v.name.to_ascii_lowercase()
        } else {
            v.name.clone()
        };
        let aliases = &v.aliases;
        quote! { #name #( | #aliases )* => ::core::result::Result::Ok(Self::#variant) }
    });
    let subject = if ignore_case {
        quote! { s.to_ascii_lowercase().as_str() }
    } else {
        quote! { s }
    };
    quote! {
        impl #ident {
            #[must_use]
            pub const fn as_str(#receiver) -> &'static str {
                match self {
                    #( #as_str_arms, )*
                }
            }

            pub fn parse(s: &str) -> ::core::result::Result<Self, #unknown> {
                match #subject {
                    #( #parse_arms, )*
                    other => ::core::result::Result::Err(#unknown::new(#kind, other)),
                }
            }
        }

        impl ::core::fmt::Display for #ident {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::core::str::FromStr for #ident {
            type Err = #unknown;

            fn from_str(s: &str) -> ::core::result::Result<Self, #unknown> {
                Self::parse(s)
            }
        }

        #utils::sql_text_enum!(#ident);
    }
}

fn keys(attrs: &[Attribute]) -> syn::Result<Vec<Meta>> {
    let mut out = Vec::new();
    for attr in attrs
        .iter()
        .filter(|a| a.path().is_ident("orca") || a.path().is_ident("serde"))
    {
        out.extend(attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?);
    }
    Ok(out)
}

fn snake(ident: &str, separator: char) -> String {
    let mut out = String::new();
    for (i, c) in ident.char_indices() {
        if c.is_ascii_uppercase() && i != 0 {
            out.push(separator);
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

fn words(ident: &str) -> String {
    snake(ident, ' ')
}

fn rename(ident: &str, rule: Option<&str>) -> String {
    match rule {
        Some("lowercase") => ident.to_ascii_lowercase(),
        Some("UPPERCASE") => ident.to_ascii_uppercase(),
        Some("camelCase") => {
            let mut chars = ident.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_ascii_lowercase().to_string() + chars.as_str()
            })
        }
        Some("snake_case") => snake(ident, '_'),
        Some("SCREAMING_SNAKE_CASE") => snake(ident, '_').to_ascii_uppercase(),
        Some("kebab-case") => snake(ident, '-'),
        Some("SCREAMING-KEBAB-CASE") => snake(ident, '-').to_ascii_uppercase(),
        Some(_) | None => ident.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variant_names_follow_serde_rename_rules() {
        assert_eq!(rename("ToolUse", Some("snake_case")), "tool_use");
        assert_eq!(rename("ToolUse", Some("kebab-case")), "tool-use");
        assert_eq!(rename("ToolUse", Some("camelCase")), "toolUse");
        assert_eq!(rename("ToolUse", Some("SCREAMING_SNAKE_CASE")), "TOOL_USE");
        assert_eq!(rename("ToolUse", Some("lowercase")), "tooluse");
        assert_eq!(rename("ToolUse", None), "ToolUse");
        assert_eq!(words("CapabilityState"), "capability state");
    }

    #[test]
    fn unit_enums_get_strings_from_their_serde_names() {
        let attr: PluginStructAttr =
            syn::parse2(quote! { copy, ignore_case, rename_all = "snake_case" }).unwrap();
        let mut item: DeriveInput = syn::parse2(quote! {
            pub enum Severity {
                #[orca(alias = "Warning")]
                Warn,
                #[orca(rename = "crit")]
                CriticalAlert,
            }
        })
        .unwrap();
        let out = generate(&attr, &mut item).unwrap().to_string();
        assert!(!quote!(#item).to_string().contains("alias"), "{out}");
        assert!(out.contains("Self :: Warn => \"warn\""), "{out}");
        assert!(out.contains("Self :: CriticalAlert => \"crit\""), "{out}");
        assert!(out.contains("\"warn\" | \"warning\""), "{out}");
        assert!(out.contains("to_ascii_lowercase"), "{out}");
        assert!(out.contains("\"severity\""), "{out}");
    }

    #[test]
    fn data_enums_get_no_strings() {
        let mut item: DeriveInput = syn::parse2(quote! {
            pub enum E { A(u8) }
        })
        .unwrap();
        assert!(
            generate(&PluginStructAttr::default(), &mut item)
                .unwrap()
                .is_empty()
        );
    }
}
