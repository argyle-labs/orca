use proc_macro2::{Span, TokenStream as TokenStream2};
use syn::{Expr, ExprLit, Lit, LitStr};

pub mod plugin_error;
pub mod plugin_struct;
pub mod snake_aliases;

#[must_use]
pub fn deprecation_shim(span: Span, note: &str) -> TokenStream2 {
    quote::quote_spanned! {span=>
        const _: () = {
            #[deprecated(note = #note)]
            struct OrcaDeprecatedNaming;
            let _ = OrcaDeprecatedNaming;
        };
    }
}

#[must_use]
pub fn derived_tool_id(tool: &str) -> String {
    let hash = |seed: u64| {
        tool.bytes().fold(seed, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    };
    let hi = hash(0xcbf2_9ce4_8422_2325);
    let lo = hash(0x6c62_272e_07bb_0142);
    let hi = (hi & !0xf000) | 0x7000;
    let lo = (lo & !(0b11 << 62)) | (0b10 << 62);
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        hi >> 32,
        (hi >> 16) & 0xffff,
        hi & 0xffff,
        lo >> 48,
        lo & 0xffff_ffff_ffff
    )
}

#[must_use]
pub fn is_canonical_uuidv7(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => matches!(c, b'0'..=b'9' | b'a'..=b'f'),
        })
        && b[14] == b'7'
        && matches!(b[19], b'8' | b'9' | b'a' | b'b')
}

pub fn lit_str(expr: &Expr) -> syn::Result<LitStr> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Str(s), ..
        }) => Ok(s.clone()),
        _ => Err(syn::Error::new_spanned(expr, "expected string literal")),
    }
}

#[must_use]
pub fn default_crate_path() -> syn::Path {
    let found = ["orca-macro-runtime", "orca-plugin-toolkit"]
        .into_iter()
        .find_map(|package| proc_macro_crate::crate_name(package).ok());
    match found {
        Some(proc_macro_crate::FoundCrate::Name(name)) => {
            let ident = syn::Ident::new(&name, Span::call_site());
            syn::parse_quote!(::#ident)
        }
        Some(proc_macro_crate::FoundCrate::Itself) => syn::parse_quote!(crate),
        None => syn::parse_quote!(::plugin_toolkit),
    }
}

pub fn parse_path(expr: &Expr) -> syn::Result<syn::Path> {
    match expr {
        Expr::Path(p) => Ok(p.path.clone()),
        _ => Err(syn::Error::new_spanned(
            expr,
            "expected a path (e.g. `::plugin_toolkit` or `::macro_runtime`)",
        )),
    }
}

#[must_use]
pub fn is_doc_comment(attr: &syn::Attribute) -> bool {
    attr.path().is_ident("doc") && matches!(attr.meta, syn::Meta::NameValue(_))
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    #[test]
    fn derived_crud_tool_ids_are_stable_canonical_uuidv7s() {
        let id = derived_tool_id("nfs.create");
        assert!(is_canonical_uuidv7(&id), "{id}");
        assert_eq!(id, derived_tool_id("nfs.create"));
        assert_ne!(id, derived_tool_id("nfs.update"));
    }

    #[test]
    fn lit_str_accepts_string_literal() {
        let expr: Expr = parse_quote!("hello");
        assert_eq!(lit_str(&expr).unwrap().value(), "hello");
    }

    #[test]
    fn lit_str_rejects_non_string_literal() {
        let expr: Expr = parse_quote!(42);
        assert!(lit_str(&expr).is_err());
    }
}
