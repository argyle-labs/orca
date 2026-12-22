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
        && b.get(14) == Some(&b'7')
        && matches!(b.get(19), Some(b'8' | b'9' | b'a' | b'b'))
}

pub fn lit_str(expr: &Expr) -> syn::Result<LitStr> {
    if let Expr::Lit(ExprLit {
        lit: Lit::Str(s), ..
    }) = expr
    {
        Ok(s.clone())
    } else {
        Err(syn::Error::new_spanned(expr, "expected string literal"))
    }
}

const TOOLKIT_LIB: &str = "plugin_toolkit";

const MACRO_ANCHORS: [(&str, &str); 2] = [
    ("orca-plugin-toolkit", TOOLKIT_LIB),
    ("orca-macro-runtime", "macro_runtime"),
];

#[must_use]
pub fn default_crate_path() -> syn::Path {
    let extern_name = calling_manifest()
        .and_then(|manifest| anchor_extern_name(&manifest))
        .unwrap_or_else(|| TOOLKIT_LIB.to_owned());
    let ident = syn::Ident::new(&extern_name, Span::call_site());
    syn::parse_quote!(::#ident)
}

#[expect(
    clippy::disallowed_methods,
    reason = "proc-macro reads the cargo-provided CARGO_MANIFEST_DIR; utils::env would be a dependency cycle"
)]
fn calling_manifest() -> Option<toml::Table> {
    let dir = std::env::var_os("CARGO_MANIFEST_DIR")?;
    let text = std::fs::read_to_string(std::path::Path::new(&dir).join("Cargo.toml")).ok()?;
    text.parse().ok()
}

fn anchor_extern_name(manifest: &toml::Table) -> Option<String> {
    let package = manifest
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(toml::Value::as_str);
    let dependencies = normal_dependencies(manifest);
    MACRO_ANCHORS.iter().find_map(|&(anchor, lib)| {
        if package == Some(anchor) {
            return Some(lib.to_owned());
        }
        dependencies
            .iter()
            .find(|(key, spec)| depends_on(key, spec, anchor))
            .map(|(key, _)| {
                if key.as_str() == anchor {
                    lib.to_owned()
                } else {
                    key.replace('-', "_")
                }
            })
    })
}

fn normal_dependencies(manifest: &toml::Table) -> Vec<(&String, &toml::Value)> {
    let targets = manifest
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|targets| targets.values());
    std::iter::once(manifest.get("dependencies"))
        .chain(targets.map(|target| target.get("dependencies")))
        .flatten()
        .filter_map(toml::Value::as_table)
        .flat_map(|table| table.iter())
        .collect()
}

fn depends_on(key: &str, spec: &toml::Value, anchor: &str) -> bool {
    let package = spec
        .get("package")
        .and_then(toml::Value::as_str)
        .unwrap_or(key);
    package == anchor || Some(package) == anchor.strip_prefix("orca-")
}

pub fn parse_path(expr: &Expr) -> syn::Result<syn::Path> {
    if let Expr::Path(p) = expr {
        Ok(p.path.clone())
    } else {
        Err(syn::Error::new_spanned(
            expr,
            "expected a path (e.g. `::plugin_toolkit` or `::macro_runtime`)",
        ))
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

    fn extern_name_for(manifest: &str) -> Option<String> {
        anchor_extern_name(&manifest.parse().unwrap())
    }

    #[test]
    fn the_toolkit_wins_over_macro_runtime() {
        let manifest = "[dependencies]\nmacro-runtime = { workspace = true }\nplugin-toolkit = { workspace = true }\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("plugin_toolkit"));
    }

    #[test]
    fn a_core_crate_on_macro_runtime_gets_macro_runtime() {
        let manifest = "[dependencies]\nmacro-runtime = { workspace = true }\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("macro_runtime"));
    }

    #[test]
    fn dev_dependencies_are_ignored() {
        let manifest = "[dependencies]\nmacro-runtime = { workspace = true }\n[dev-dependencies]\nplugin-toolkit = { workspace = true }\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("macro_runtime"));
    }

    #[test]
    fn a_published_package_name_maps_to_its_lib_name() {
        let manifest = "[dependencies]\norca-plugin-toolkit = \"1\"\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("plugin_toolkit"));
    }

    #[test]
    fn a_renamed_dependency_keeps_its_key() {
        let manifest = "[target.'cfg(unix)'.dependencies]\ntk = { package = \"orca-plugin-toolkit\", version = \"1\" }\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("tk"));
    }

    #[test]
    fn the_anchor_itself_names_its_own_lib_for_tests_and_doctests() {
        let manifest = "[package]\nname = \"orca-macro-runtime\"\n";
        assert_eq!(extern_name_for(manifest).as_deref(), Some("macro_runtime"));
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
